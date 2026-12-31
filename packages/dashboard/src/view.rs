//! The terminal's and the desktop's views, and every surface's keys, details and forms: cards over the project table and a paged side panel
//! (activity, queue, cost), with the project's details and the forms as modals.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, TabPage, TableOpts, ViewState, block, button, col, command, fill, len, list,
    nothing, on_row, pair, s,
};

use crate::TAB;

/// The components: the numbers about all projects, and the cost of the last days.
pub(crate) const CARDS: &str = "cards";
pub(crate) const COST: &str = "cost";

const PAGES: i64 = 3;
const BAR_WIDTH: usize = 20;
/// The terminal width under which the side panel goes below the projects.
const STACK_UNDER: f32 = 110.0;
/// The table width under which only [`KEY_COLUMNS`] show.
const ALL_COLUMNS_FROM: f32 = 90.0;
/// The columns a narrow table keeps; the rest are in the project's details.
const KEY_COLUMNS: [&str; 6] = [
    "project",
    "health",
    "tasks",
    "blocked",
    "reviews_running",
    "cost_today",
];

pub(crate) fn commands() -> Vec<Command> {
    [
        (
            "details",
            "enter",
            "details",
            "show the project's details and recent events",
            true,
        ),
        (
            "close",
            "esc",
            "close",
            "close the open form or details, or clear the selection",
            false,
        ),
        (
            "new_task",
            "n",
            "new task",
            "create a task in the highlighted project",
            true,
        ),
        (
            "add",
            "A",
            "add",
            "register another git repository as a project",
            false,
        ),
        (
            "remove",
            "x",
            "remove",
            "remove the highlighted project from vett (asks first; nothing is deleted on disk)",
            true,
        ),
        (
            "sync",
            "S",
            "sync",
            "move the project's tasks along as their pull requests open, merge or close",
            true,
        ),
        (
            "terminal",
            "t",
            "terminal",
            "open a terminal in the project's root",
            true,
        ),
        (
            "editor",
            "e",
            "editor",
            "open the project's root in the editor",
            true,
        ),
        (
            "repo",
            "o",
            "repo",
            "open the project's GitHub repository in the browser",
            true,
        ),
        (
            "refresh",
            "r",
            "refresh",
            "reload every number now instead of waiting for the next update",
            false,
        ),
        (
            "next_panel",
            "}",
            "next panel",
            "show the next side panel (activity, queue, cost)",
            false,
        ),
        (
            "prev_panel",
            "{",
            "prev panel",
            "show the previous side panel",
            false,
        ),
    ]
    .into_iter()
    .map(|(name, key, short, help, on_item)| {
        let mut command = command(TAB, name, key, short, help, on_item);
        command.on_click = name == "details";
        // The editor's earlier key.
        if name == "editor" {
            command.keys.push("c".into());
        }
        command
    })
    .collect()
}

// ── helpers ─────────────────────────────────────────────────────────────────

pub(crate) fn money(v: &Value) -> String {
    format!("${:.2}", ui::num(v).unwrap_or(0.0))
}

fn count(v: &Value) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small count"
    )]
    ui::num(v).map_or(0, |n| n as u64)
}

/// `"just now"`, `"5m ago"`, `"3h ago"`, ... as vett's own `view.format_age` reads.
fn format_age(at: jiff::Timestamp, now: jiff::Timestamp) -> String {
    let secs = now.as_second() - at.as_second();
    let (future, n) = (secs < 0, secs.unsigned_abs());
    let amount = match n {
        0..=4 => return "just now".to_owned(),
        5..=59 => format!("{n}s"),
        60..=3_599 => format!("{}m", n / 60),
        3_600..=86_399 => format!("{}h", n / 3_600),
        86_400..=1_209_599 => format!("{}d", n / 86_400),
        1_209_600..=31_535_999 => format!("{}w", n / 604_800),
        _ => format!("{}y", n / 31_536_000),
    };
    if future {
        format!("in {amount}")
    } else {
        format!("{amount} ago")
    }
}

fn age(at: &Value) -> String {
    let at = s(at);
    if at.is_empty() {
        return "never".to_owned();
    }
    match at.parse() {
        Ok(t) => format_age(t, jiff::Timestamp::now()),
        Err(_) => at,
    }
}

fn each(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

// ── cards ───────────────────────────────────────────────────────────────────

/// One number about all projects.
pub(crate) struct Card {
    pub title: &'static str,
    pub value: String,
    pub subtitle: String,
    pub tone: Option<&'static str>,
}

pub(crate) fn cards(model: Model<'_>) -> Vec<Card> {
    let x = model.extras();
    let (t, c, gh) = (&x["totals"], &x["cost"], &x["github"]);
    let n = |k: &str| count(&t[k]);
    let focus: Vec<&str> = each(&model.0["focus"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let projects = if t["projects"].is_null() {
        model.shown()
    } else {
        n("projects")
    };
    let cost_of = |of: &str, total: &str| money(if c.is_object() { &c[of] } else { &t[total] });
    let subtitle = if c["cap"].is_null() {
        format!("week {}", cost_of("week", "cost_week"))
    } else {
        format!("week {} · cap {}", money(&c["week"]), money(&c["cap"]))
    };
    let cost_tone = match c["level"].as_str() {
        Some("reached") => Some("danger"),
        Some("warn") => Some("warning"),
        _ => None,
    };
    vec![
        Card {
            title: "Projects",
            value: projects.to_string(),
            subtitle: if focus.is_empty() {
                "all shown".to_owned()
            } else {
                format!("focus: {}", focus.join(", "))
            },
            tone: None,
        },
        Card {
            title: "Tasks",
            value: n("tasks").to_string(),
            subtitle: format!(
                "{} doing · {} review · {} blocked",
                n("in_progress"),
                n("in_review"),
                n("blocked")
            ),
            tone: (n("blocked") > 0).then_some("warning"),
        },
        Card {
            title: "Builds",
            value: n("builds").to_string(),
            subtitle: if n("builds") > 0 {
                format!("{} in the queue", each(&x["builds"]).len())
            } else {
                "queue empty".to_owned()
            },
            tone: (n("builds") > 0).then_some("info"),
        },
        Card {
            title: "Reviews",
            value: n("reviews_running").to_string(),
            subtitle: format!("{} queued · {} drafts", n("reviews_queued"), n("drafts")),
            tone: (n("drafts") > 0).then_some("info"),
        },
        Card {
            title: "Cost today",
            value: cost_of("today", "cost_today"),
            subtitle,
            tone: cost_tone,
        },
        Card {
            title: "GitHub",
            value: if gh.is_object() {
                count(&gh["remaining"]).to_string()
            } else {
                "?".to_owned()
            },
            subtitle: if gh.is_object() {
                format!("of {} requests left", count(&gh["limit"]))
            } else {
                "budget unknown".to_owned()
            },
            tone: (gh["low"] == true).then_some("danger"),
        },
    ]
}

// ── side panel ──────────────────────────────────────────────────────────────

/// The last events, newest first, as the items of a list.
pub(crate) fn activity(model: Model<'_>) -> Vec<Value> {
    each(&model.extras()["events"])
        .iter()
        .map(|e| {
            let kind = s(&e["kind"]);
            let at = e["project"]
                .as_str()
                .map_or_else(String::new, |p| format!("  {p}"));
            let tone = if kind.contains("failed") {
                Some("danger")
            } else if kind.contains("merged") || kind.contains("posted") {
                Some("success")
            } else {
                None
            };
            json!({ "text": format!("{:<8} {kind}{at}", age(&e["at"])), "tone": tone })
        })
        .collect()
}

/// The builds and reviews that are not finished, as the items of a list.
pub(crate) fn queue(model: Model<'_>) -> Vec<Value> {
    let x = model.extras();
    let builds = each(&x["builds"]).iter().map(|b| {
        let tone = if b["state"] == "running" {
            "info"
        } else {
            "muted"
        };
        json!({
            "text": format!("build {}  {}  {}", s(&b["id"]), s(&b["project"]), s(&b["command"])),
            "badge": b["state"],
            "tone": tone,
        })
    });
    let reviews = each(&x["reviews"]).iter().map(|r| {
        let tone = match r["state"].as_str() {
            Some("drafted") => "success",
            Some("running") => "info",
            _ => "muted",
        };
        json!({
            "text": format!("review #{}  {}  {}", s(&r["number"]), s(&r["project"]), s(&r["title"])),
            "badge": r["state"],
            "tone": tone,
        })
    });
    builds.chain(reviews).collect()
}

/// `draw(items)`, or `none` when there are no items.
fn or_nothing(items: Vec<Value>, none: &str, draw: impl FnOnce(Vec<Value>) -> Value) -> Value {
    if items.is_empty() {
        return nothing(none);
    }
    draw(items)
}

/// Page `i` of [`side_pages`], its lists drawn with `draw`.
pub(crate) fn side_page(
    model: Model<'_>,
    i: usize,
    surface: Surface,
    draw: impl FnOnce(Vec<Value>) -> Value,
) -> Value {
    match i {
        0 => or_nothing(activity(model), "no activity yet", draw),
        1 => or_nothing(
            queue(model),
            "nothing queued: builds and reviews show here",
            draw,
        ),
        _ => cost(model, surface),
    }
}

/// What agents cost on one day.
pub(crate) struct Day {
    /// `MM-DD`.
    pub date: String,
    pub cost: f64,
    pub amount: String,
}

pub(crate) fn days(model: Model<'_>) -> Vec<Day> {
    let daily = each(&model.extras()["cost"]["daily"]).iter();
    let day = |d: &Value| Day {
        date: s(&d["day"]).get(5..).unwrap_or("").to_owned(),
        cost: d["cost"].as_f64().unwrap_or(0.0),
        amount: money(&d["cost"]),
    };
    daily.map(day).collect()
}

/// A line of the terminal's bars; the desktop draws a chart.
fn bar(day: &Day, top: f64) -> Value {
    let share = if top > 0.0 { day.cost / top } else { 0.0 };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "within 0..=BAR_WIDTH"
    )]
    let done = (share.clamp(0.0, 1.0) * BAR_WIDTH as f64).round() as usize;
    ui::spans(vec![
        ui::span(format!("{}  {}  ", day.date, day.amount), None),
        ui::span("█".repeat(done), Some("success")),
        json!({ "text": "░".repeat(BAR_WIDTH - done), "dim": true }),
    ])
}

fn cost(model: Model<'_>, surface: Surface) -> Value {
    let c = &model.extras()["cost"];
    let daily = days(model);
    if daily.is_empty() {
        return nothing("no agent cost recorded yet");
    }
    let cap = if c["cap"].is_null() {
        "none".to_owned()
    } else {
        format!("{} ({} spent)", money(&c["cap"]), money(&c["spent"]))
    };
    let mut lines = vec![ui::kv(vec![
        pair("today", money(&c["today"]), None),
        pair("this week", money(&c["week"]), None),
        pair("cap", cap, None),
    ])];
    if surface == Surface::Tui {
        let top = daily.iter().map(|d| d.cost).fold(0.0, f64::max);
        lines.extend(daily.iter().map(|d| bar(d, top)));
    } else {
        let height = json!({ "height": crate::gui::COST });
        lines.push(ui::merge(ui::component(COST, &[]), height));
    }
    col(lines, Vec::new())
}

/// The titles of the side panel's pages: activity, queue and cost.
pub(crate) fn side_pages(model: Model<'_>) -> Vec<TabPage> {
    let x = model.extras();
    let queued = each(&x["builds"]).len() + each(&x["reviews"]).len();
    let mut queue_page = TabPage::new("Queue", Value::Null);
    queue_page.badge = Some(queued.to_string());
    vec![
        TabPage::new("Activity", Value::Null),
        queue_page,
        TabPage::new("Cost", Value::Null),
    ]
}

fn side(model: Model<'_>, state: &ViewState, surface: Surface) -> Value {
    let page = state.int("page").unwrap_or(1);
    ui::paged(side_pages(model), page, "page", |i| {
        side_page(model, i, surface, |items| list(items, None))
    })
}

// ── detail and forms ────────────────────────────────────────────────────────

pub(crate) fn detail(model: Model<'_>, r: &Value) -> Value {
    let mine: Vec<Value> = each(&model.extras()["recent"][s(&r["project"])])
        .iter()
        .map(|e| json!({ "text": format!("{:<8} {}", age(&e["at"]), s(&e["kind"])) }))
        .collect();
    let health = s(&r["health"]);
    let tone = match health.as_str() {
        "attention" => Some("danger"),
        "busy" => Some("warning"),
        _ => None,
    };
    let n = |k: &str| count(&r[k]);
    let tasks = format!(
        "{} active: {} planned · {} doing · {} in review · {} blocked",
        n("tasks"),
        n("planned"),
        n("in_progress"),
        n("in_review"),
        n("blocked")
    );
    let reviews = format!(
        "{} running · {} queued · {} drafts",
        n("reviews_running"),
        n("reviews_queued"),
        n("drafts")
    );
    let spent = format!(
        "{} today · {} this week",
        money(&r["cost_today"]),
        money(&r["cost_week"])
    );
    let recent = if mine.is_empty() {
        nothing("no recent events")
    } else {
        list(mine, None)
    };
    col(
        vec![
            ui::kv(vec![
                pair("repo", s(&r["repo"]), None),
                pair("root", s(&r["root"]), None),
                pair("branch", s(&r["branch"]), None),
                pair("state", health, tone),
                pair("tasks", tasks, (n("blocked") > 0).then_some("warning")),
                pair("builds", format!("{} running or queued", n("builds")), None),
                pair("reviews", reviews, None),
                pair("cost", spent, None),
                pair("active", age(&r["last_activity"]), None),
            ]),
            block(Some("Recent"), recent, None),
        ],
        vec![fill(2), fill(1)],
    )
}

/// Opens the form of a new task in the highlighted project, empty.
fn new_task_form(view: &ViewContext) -> Value {
    let empty = json!({ "name": "", "priority": "normal", "base": "", "issue": "" });
    ui::open(view, "new_task", empty)
}

pub(crate) fn add_project_form(view: &ViewContext) -> Value {
    ui::open(view, "add_project", json!({ "path": "" }))
}

/// `args` go along with what is typed.
pub(crate) fn task_form(args: Value) -> Value {
    ui::picks_base(ui::form(
        "new_task",
        vec![
            ui::field_spec("name", "name", "text", json!({ "required": true })),
            ui::field_spec(
                "priority",
                "priority",
                "select",
                json!({ "options": ["normal", "urgent", "high", "low"], "value": "normal" }),
            ),
            ui::field_spec(
                "base",
                "base (empty: default branch, auto: the agent picks)",
                "text",
                json!({}),
            ),
            ui::field_spec("issue", "issue #", "text", json!({})),
        ],
        "Create task",
        "task",
        Some(args),
    ))
}

pub(crate) fn add_form() -> Value {
    ui::form(
        "add_project",
        vec![ui::field_spec(
            "path",
            "path to a git repository",
            "text",
            json!({ "required": true }),
        )],
        "Add project",
        "add",
        None,
    )
}

pub(crate) const WELCOME: &str = "## Welcome to vett\n\
\n\
No projects are registered yet. A project is a git repository vett watches:\n\
its pull requests, tasks, builds, reviews and agent cost show here.\n\n";

fn welcome(state: &ViewState) -> Value {
    let text = ui::markdown(format!(
        "{WELCOME}Press **A** to add one, or run `vett project add <path>`."
    ));
    if state.mode() == Some("add_project") {
        return col(
            vec![text, block(Some("Add a project"), add_form(), None)],
            vec![fill(1), len(6)],
        );
    }
    text
}

// ── page ────────────────────────────────────────────────────────────────────

/// Whether none are registered. Rows still loading, or that could not be loaded, are not no
/// projects.
pub(crate) fn no_projects(model: Model<'_>) -> bool {
    let known = !model.loading() && !model.failed();
    known && model.total() == 0 && model.query().is_empty()
}

fn body(view: &ViewContext, state: &ViewState) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    if no_projects(model) {
        return block(Some("Dashboard"), welcome(state), None);
    }
    let stacked = !gui && view.size.width < STACK_UNDER;
    let table_width = view.size.width * if stacked { 1.0 } else { 0.6 };
    let table = ui::table(
        "no project matches the query",
        TableOpts {
            align: gui.then_some("left"),
            columns: (!gui && table_width < ALL_COLUMNS_FROM)
                .then(|| KEY_COLUMNS.map(String::from).to_vec()),
            ..TableOpts::default()
        },
    );
    let mut main = block(Some(&ui::title(model, "")), table, None);
    if gui {
        main = ui::with_actions(main, actions(view), true);
    }
    let split = ui::split(
        if stacked { "v" } else { "h" },
        if gui { 0.64 } else { 0.6 },
        main,
        block(None, side(model, state, view.surface), None),
    );
    let height = if gui {
        crate::gui::CARDS
    } else {
        crate::tui::CARDS
    };
    let body = col(
        vec![ui::component(CARDS, &[]), split],
        vec![len(height), fill(1)],
    );
    let highlighted = model.focused();
    let popup = |body, top, title: &str| ui::overlay(body, top, None, None, Some(title));
    match (state.mode(), highlighted) {
        (Some("new_task"), Some(r)) => popup(
            body,
            // It names its project: the rows a form acts on may be a selection.
            task_form(json!({ "project": s(&r["project"]) })),
            &format!("New task in {}", s(&r["project"])),
        ),
        (Some("add_project"), _) => popup(body, add_form(), "Add a project"),
        (_, Some(r)) if state.bool("detail") == Some(true) => popup(
            body,
            detail(model, r),
            &format!("Project: {}", s(&r["project"])),
        ),
        _ => body,
    }
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let state = ViewState::of(view);
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let (mut children, mut sizes) = (Vec::new(), Vec::new());
    if let Some(bar) = toolbar(view).filter(|_| gui) {
        children.push(bar);
        sizes.push(len(2));
    }
    children.push(body(view, &state));
    sizes.push(fill(1));
    if gui {
        children.push(ui::hints(None));
        sizes.push(len(1));
    } else {
        if model.focused().is_some() {
            children.push(ui::hints(Some("item")));
            sizes.push(len(1));
        }
        children.push(ui::hints(Some("package")));
        sizes.push(len(1));
    }
    ui::prune(col(children, sizes))
}

/// The tab's own actions, above the page (desktop).
fn toolbar(view: &ViewContext) -> Option<Value> {
    ui::toolbar(vec![
        button("Add project…", add_project_form(view)),
        button("Refresh", json!({ "refresh": true })),
    ])
}

/// What the highlighted project can do (desktop and phone).
pub(crate) fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut new_task = button("New task…", new_task_form(view));
    new_task["variant"] = json!("primary");
    let mut items = vec![new_task];
    let root = s(&r["root"]);
    // They open on the computer.
    if !root.is_empty() && !ui::on_phone(view) {
        for (label, kind) in [("Terminal", "terminal"), ("Editor", "editor")] {
            items.push(button(
                label,
                json!({ "launch": { "kind": kind, "path": root } }),
            ));
        }
    }
    items.push(button(
        "Sync tasks",
        json!({ "action": "sync", "rows": [r["id"]] }),
    ));
    if let Some(uri) = ui::uri(&r["url"]) {
        items.push(ui::link("Repository", uri));
    }
    items.push(button(
        "Remove project…",
        json!({ "action": "remove", "rows": [r["id"]] }),
    ));
    ui::toolbar(items)
}

// ── keys ────────────────────────────────────────────────────────────────────

fn launch(view: &ViewContext, kind: &str) -> Value {
    if ui::on_phone(view) {
        return ui::notify("that opens a window on the computer");
    }
    on_row(view, "project", |r| {
        let root = s(&r["root"]);
        if root.is_empty() {
            return ui::notify(format!("no root known for {}", s(&r["project"])));
        }
        json!({ "launch": { "kind": kind, "path": root } })
    })
}

fn turn(state: &ViewState, delta: i64) -> Value {
    if state.mode().is_some() || state.bool("detail") == Some(true) {
        return ui::pass();
    }
    let now = state.int("page").unwrap_or(1);
    state.set(json!({ "page": (now - 1 + delta).rem_euclid(PAGES) + 1 }))
}

pub(crate) fn run_command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let state = ViewState::of(view);
    let model = Model::of(view);
    let open = state.bool("detail") == Some(true);
    let effects = match name {
        "details" if model.focused().is_none() => ui::pass(),
        "details" => state.set(json!({ "detail": !open })),
        "close" if state.mode().is_some() || open => ui::close(view),
        "close" => ui::pass(),
        "new_task" => on_row(view, "project", |_| new_task_form(view)),
        "add" => add_project_form(view),
        "remove" | "sync" => on_row(
            view,
            "project",
            |r| json!({ "action": name, "rows": [r["id"]] }),
        ),
        "terminal" | "editor" => launch(view, name),
        "repo" => match model.focused().and_then(|r| ui::uri(&r["url"])) {
            Some(uri) => ui::open_url(&uri),
            None => ui::notify("this project has no GitHub repository"),
        },
        "refresh" => json!({ "refresh": true }),
        "next_panel" => turn(&state, 1),
        "prev_panel" => turn(&state, -1),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    };
    Ok(ui::prune(effects))
}

/// Closes the form whose action succeeded; says what went wrong otherwise.
pub(crate) fn action_result(view: &ViewContext, result: &Value) -> Value {
    if result["dry_run"] == true {
        return json!({});
    }
    let action = s(&result["action"]);
    if result["ok"] != true {
        let error = &result["error"];
        let why = error["message"]
            .as_str()
            .map_or_else(|| s(error), str::to_owned);
        return ui::notify(format!("{action} failed: {why}"));
    }
    let closed = ViewState::of(view).with(json!({}), &["mode"]);
    match action.as_str() {
        "task" => {
            json!({ "state": closed, "notify": ui::task_created(&result["value"]), "refresh": true })
        }
        "add" => json!({ "state": closed, "notify": "project added", "refresh": true }),
        "sync" => json!({ "notify": "tasks synced", "refresh": true }),
        // The details would turn into those of the next project.
        "remove" if ui::on_phone(view) => ui::close(view),
        _ => json!({}),
    }
}
