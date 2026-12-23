//! Both surfaces' views and keys. They differ in the hint lines (terminal) and in the
//! toolbar and buttons (desktop).

use serde_json::{Value, json};
use vett_sdk::protocol::{ActionContext, Command, Error, Param, ParamType, Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, close, col, command as cmd, copy, counts,
    detail_open, dismiss, draft_wizard, field_spec, fill, form, kv, len, merge, nothing, notify,
    on_row, open, open_tab_at, page, pair, prune, s, table, text, title, toolbar, with_toolbar,
    words,
};

use crate::model::PRIORITIES;

const TAB: &str = "tasks";

const RULES: [(&str, &str, &str); 4] = [
    ("urgent", "Urgent", "danger"),
    ("blocked", "Blocked", "warning"),
    ("high", "High", "warning"),
    ("stale", "Stale", "muted"),
];

/// Key, command, short name, help.
const ITEM_KEYS: [(&str, &str, &str, &str); 13] = [
    (
        "enter",
        "inspect",
        "inspect",
        "show or hide the task's details",
    ),
    ("l", "launch", "launch", "launch claude for the task"),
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
        "task",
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
        "task",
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
    values[if issue { "issue" } else { "pr" }] = of("number").into();
    values["base"] = if issue {
        "auto".into()
    } else {
        of("base").into()
    };
    open(view, "new_task", values)
}

fn cell(r: &Value, key: &str) -> String {
    s(&r[key])
}

fn is_empty(r: &Value, key: &str) -> bool {
    vett_ui::empty(&r[key])
}

/// The row's prompt (from the rule that tagged it), if any.
fn prompt(r: &Value) -> Option<&str> {
    r["prompt"].as_str()
}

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

fn detail(view: &ViewContext) -> Value {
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
        pair(
            "task",
            format!("{} ({})", cell(r, "slug"), cell(r, "name")),
            None,
        ),
        pair("status", status.clone(), status_tone(&status)),
        pair(
            "kind",
            format!("{} · priority {}", cell(r, "kind"), cell(r, "priority")),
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
    if status == "abandoned" {
        children.push(text("abandoned: x deletes it", Some("muted")));
        sizes.push(len(1));
    } else if view.surface == Surface::Tui {
        children.push(text(
            "l launch · L launch… · t terminal · e editor · p open PR · V go to PR · x delete · A abandon",
            Some("muted"),
        ));
        sizes.push(len(2));
    }
    if let Some(p) = prompt(r) {
        let body = merge(text(p, None), json!({ "wrap": true }));
        children.push(block(Some("prompt"), body, None));
        sizes.push(len(5));
    }
    block(
        Some(&format!("Task: {}", cell(r, "slug"))),
        col(children, sizes),
        None,
    )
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
        let form = form("new_task", fields, "Create task", "create", None);
        return Some(block(Some("New task"), form, None));
    }
    let r = model.focused()?;
    let slug = cell(r, "slug");
    let boxed = |heading: String, fields, label, action, tone| {
        // Told from the key, which starts the agent itself.
        let args = (mode == "launch").then(|| json!({ "start": true }));
        block(
            Some(&heading),
            form(mode, fields, label, action, args),
            tone,
        )
    };
    Some(match mode {
        "launch" => boxed(
            format!("Launch {slug}"),
            vec![
                input("prompt", "prompt", json!({ "value": prompt(r) })),
                select(
                    "mode",
                    "mode",
                    json!({ "options": ["plan", "edit", "auto"], "value": "plan" }),
                ),
                select(
                    "effort",
                    "effort",
                    json!({ "options": ["", "low", "medium", "high", "max"] }),
                ),
                input("model", "model", none()),
                input("mentions", "files (@path, space separated)", none()),
                input("terminal", "terminal", json!({ "value": "default" })),
            ],
            "Launch agent",
            "launch",
            None,
        ),
        "delete" => boxed(
            format!("Delete {slug}?"),
            vec![
                check("remove_worktree", "remove its worktree", true),
                check("delete_branch", "delete its branch too", false),
                check("force", "force (discard uncommitted work)", false),
            ],
            "Delete task",
            "delete",
            Some("danger"),
        ),
        "status" => boxed(
            format!("Status of {slug}"),
            vec![select(
                "status",
                "status",
                json!({
                    "options": ["planned", "claimed", "in_progress", "in_review", "done", "blocked", "abandoned"],
                    "value": cell(r, "status"),
                }),
            )],
            "Set status",
            "status",
            None,
        ),
        "open_pr" => boxed(
            format!("Open a pull request for {slug}"),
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

fn delete_wizard(view: &ViewContext) -> Value {
    open(
        view,
        "delete",
        json!({ "remove_worktree": true, "delete_branch": false, "force": false }),
    )
}

/// What the highlighted task can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let runs =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = Vec::new();
    if !is_empty(r, "worktree") {
        let path = cell(r, "worktree");
        items.push(button(
            "Launch agent",
            json!({
                "action": "launch",
                "rows": [r["id"]],
                "args": { "terminal": "default" },
                "launch": { "kind": "agent", "path": path, "task": cell(r, "slug"), "prompt": prompt(r) },
            }),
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
    items.push(runs("Raise priority", "raise"));
    items.push(runs("Lower priority", "lower"));
    items.push(runs("Abandon task", "abandon"));
    items.push(button("Delete task…", delete_wizard(view)));
    toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let opts = TableOpts {
        align: gui.then_some("left"),
        columns: vett_ui::beside_detail(view, detail_open(view), &["slug", "status"]),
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
        wizard: draft_wizard(
            view,
            CONFIRM,
            "The drafted pull request",
            "Open pull request",
            "open_pr",
        )
        .or_else(|| wizard(view)),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui
        .then(|| {
            let effect = json!({ "state": { "mode": "new_task", "detail": false } });
            let new = merge(button("New task…", effect), json!({ "variant": "primary" }));
            toolbar(vec![new])
        })
        .flatten();
    prune(with_toolbar(top, body))
}

// ---------------------------------------------------------------- keys

/// What `l` opens: an agent session in the task's worktree, recorded as launched. `values`
/// are the launch form's, while it is open.
fn launch(r: &Value, values: &Value) -> Value {
    let typed = |key: &str| values[key].as_str().filter(|s| !s.is_empty());
    let mentions = words(values["mentions"].as_str().unwrap_or(""));
    let terminal = typed("terminal").unwrap_or("default");
    let (mode, effort, model) = (typed("mode"), typed("effort"), typed("model"));
    let mut out = json!({
        "action": "launch",
        "rows": [r["id"]],
        "args": {
            "terminal": terminal,
            "mode": mode,
            "effort": effort,
            "model": model,
            "mentions": (!mentions.is_empty()).then_some(mentions),
        },
    });
    if !is_empty(r, "worktree") {
        out["launch"] = json!({
            "kind": "agent",
            "path": cell(r, "worktree"),
            "task": cell(r, "slug"),
            "prompt": typed("prompt").or_else(|| prompt(r)),
            "mode": mode,
            "effort": effort,
            "model": model,
        });
    }
    out
}

/// Starts the agent the launch form asked for, now that the launch is recorded.
pub(crate) fn launched(view: &ViewContext, result: &Value) -> Option<Value> {
    let agent = &result["value"]["start"];
    (result["ok"] == true && result["action"] == "launch" && agent.is_object())
        .then(|| json!({ "launch": agent, "state": close(view)["state"] }))
}

/// The Pull requests tab, showing the task's pull request.
fn pull_request(r: &Value) -> Value {
    if is_empty(r, "pr") {
        return notify(format!(
            "{} has no pull request: p opens one",
            cell(r, "slug")
        ));
    }
    let query = format!("repo:{} number:{}", cell(r, "repo"), cell(r, "pr"));
    open_tab_at("page:github:prs", &query)
}

/// `then(path)` if the highlighted task has a worktree.
fn in_worktree(view: &ViewContext, then: impl FnOnce(String) -> Value) -> Value {
    on_row(view, "task", |r| {
        if is_empty(r, "worktree") {
            notify(format!(
                "{} has no worktree yet: l launches it first",
                cell(r, "slug")
            ))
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
    Ok(prune(match name {
        "inspect" => state.set(json!({ "detail": !detail_open(view) })),
        "close" => dismiss(view, detail_open(view)),
        "new" => {
            let model = Model::of(view);
            // Unset, the form starts on the first project.
            let project = model.0["focus"][0]
                .as_str()
                .map(str::to_owned)
                .or_else(|| model.focused().map(|r| cell(r, "project")));
            if model.extras()["projects"] == json!([]) {
                return Ok(notify(
                    "no projects yet: add one on the Project List tab, or `vett project add <path>`",
                ));
            }
            open(
                view,
                "new_task",
                json!({ "project": project, "priority": "normal", "kind": "dev" }),
            )
        }
        "new_from_pr" => new_from(view, args, false),
        "new_from_issue" => new_from(view, args, true),
        "launch" => on_task(&|r| {
            let launching = state.mode() == Some("launch");
            let values = if launching {
                state.form("launch").clone()
            } else {
                Value::Null
            };
            let mut out = launch(r, &values);
            if launching {
                out["state"] = close(view)["state"].clone();
            }
            out
        }),
        "launch_with" => on_task(&|r| {
            let values =
                json!({ "prompt": prompt(r).unwrap_or(""), "mode": "plan", "terminal": "default" });
            open(view, "launch", values)
        }),
        "terminal" => in_worktree(
            view,
            |path| json!({ "launch": { "kind": "terminal", "path": path } }),
        ),
        "edit" => in_worktree(
            view,
            |path| json!({ "launch": { "kind": "editor", "path": path } }),
        ),
        "delete" => on_task(&|_| delete_wizard(view)),
        "abandon" => on_task(&|r| json!({ "action": "abandon", "rows": [r["id"]] })),
        "raise" | "lower" => action_key(view, name),
        "status" => on_task(&|r| open(view, "status", json!({ "status": cell(r, "status") }))),
        "open_pr" => on_task(&|r| {
            if is_empty(r, "pr") {
                open(
                    view,
                    "open_pr",
                    json!({ "base": cell(r, "base"), "draft": false }),
                )
            } else {
                notify(format!(
                    "{} already has PR #{}",
                    cell(r, "slug"),
                    cell(r, "pr")
                ))
            }
        }),
        "copy_branch" => on_task(&|r| copy(&cell(r, "branch"))),
        "pr" => on_task(&pull_request),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
