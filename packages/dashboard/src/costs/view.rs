//! The terminal's and the desktop's views, and every surface's keys and details: the table of one grouping beside the total, the daily cap
//! and the cost of each day.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, TableOpts, ViewState, block, button, col, command, fill, len, nothing,
    on_row, pair, s,
};

use super::TAB;
use super::model::{GROUPS, MONTH, PERIODS, calls, digits, money, percent};
use crate::view::Day;

/// The components: the cost of the last days, and what turns the table to the focus.
pub(crate) const DAYS: &str = "days";
pub(crate) const FOLLOW: &str = "follow";

const CAP: &str = "cost.daily_cap_usd";
/// The terminal width under which the totals and days go above and below the table.
const STACK_UNDER: f32 = 110.0;
/// The terminal height under which a stacked page has no room for the days and the note.
const SHORT_UNDER: f32 = 20.0;

pub(crate) fn commands() -> Vec<Command> {
    let also = |mut command: Command, key: &str| {
        command.keys.push(key.into());
        command
    };
    let c = |name, key, short, help, on_item| command(TAB, name, key, short, help, on_item);
    vec![
        c(
            "inspect",
            "enter",
            "inspect",
            "show the row's tokens and cost per call",
            true,
        ),
        c("close", "esc", "close", "close the row's details", false),
        also(
            c(
                "prev",
                "h",
                "prev",
                "group by the previous of project, action, day, model",
                false,
            ),
            "left",
        ),
        also(
            c(
                "next",
                "l",
                "next",
                "group by the next of project, action, day, model",
                false,
            ),
            "right",
        ),
        c(
            "period",
            "p",
            "period",
            "show the next period: today, 24 hours, 7 days, 30 days",
            false,
        ),
        c(
            "cap",
            "V",
            "daily cap",
            "go to the daily cap on the Settings page",
            false,
        ),
    ]
}

// ── what is shown ───────────────────────────────────────────────────────────

/// The grouping and period the query picks.
#[derive(Clone, Copy)]
pub(crate) struct Pick {
    pub by: &'static str,
    pub since: &'static str,
}

/// The one of `values` that `query` names with `key`; `None` without one or with several.
fn named(query: &str, key: &str, values: &[&'static str]) -> Option<&'static str> {
    let mut found = query
        .split_whitespace()
        .filter_map(|t| t.strip_prefix(key)?.strip_prefix(':'));
    let one = found.next().filter(|_| found.next().is_none())?;
    values.iter().find(|v| **v == one).copied()
}

/// What `query` shows, when that is one grouping of one period and scope.
pub(crate) fn pick(query: &str) -> Option<Pick> {
    if query.split_whitespace().any(|t| t == "OR") {
        return None;
    }
    named(query, "scope", &["all", "project"])?;
    Some(Pick {
        by: named(query, "by", &GROUPS)?,
        since: named(query, "since", &PERIODS)?,
    })
}

/// What the person added to the query.
fn rest(query: &str) -> Vec<&str> {
    let own = |t: &&str| ["by:", "since:", "scope:"].iter().any(|k| t.starts_with(k));
    query.split_whitespace().filter(|t| !own(t)).collect()
}

pub(crate) fn focus(model: Model<'_>) -> Vec<&str> {
    let names = model.0["focus"].as_array();
    names
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The query for `by` and `since` of the focused projects, or of all of them together.
fn query(model: Model<'_>, by: &str, since: &str, rest: &[&str]) -> String {
    let scope = if focus(model).is_empty() {
        "all"
    } else {
        "project"
    };
    let mut out = format!("by:{by} since:{since} scope:{scope}");
    for t in rest {
        out.push(' ');
        out.push_str(t);
    }
    out
}

/// The query to show instead, when the focus changed since this one was set.
pub(crate) fn follow(view: &ViewContext) -> Option<String> {
    let model = Model::of(view);
    let now = model.query();
    let pick = pick(now).filter(|p| p.by != "project")?;
    let scope = if focus(model).is_empty() {
        "all"
    } else {
        "project"
    };
    let turned = named(now, "scope", &["all", "project"]) != Some(scope);
    turned.then(|| query(model, pick.by, pick.since, &rest(now)))
}

pub(crate) fn period(since: &str) -> &'static str {
    match since {
        "today" => "today",
        "24h" => "last 24 hours",
        "7d" => "last 7 days",
        _ => "last 30 days",
    }
}

/// Whether `project` is shown: focused, or there is no focus.
fn shows(focus: &[&str], project: &str) -> bool {
    focus.is_empty() || focus.iter().any(|f| f.eq_ignore_ascii_case(project))
}

/// Calls and dollars of the projects shown since `since`.
fn total(model: Model<'_>, since: &str) -> Option<(u64, f64)> {
    let focus = focus(model);
    let projects = model.extras()["totals"][since].as_object()?;
    let shown = projects.iter().filter(|(name, _)| shows(&focus, name));
    Some(shown.fold((0, 0.0), |(calls, usd), (_, t)| {
        (
            calls + t["calls"].as_u64().unwrap_or(0),
            usd + t["usd"].as_f64().unwrap_or(0.0),
        )
    }))
}

/// The cap that applies to what is shown: a single focused project may have its own.
fn cap(model: Model<'_>) -> &Value {
    let x = model.extras();
    if let [one] = focus(model)[..] {
        let own = x["caps"].as_object().into_iter().flatten();
        if let Some((_, cap)) = own.into_iter().find(|(p, _)| p.eq_ignore_ascii_case(one)) {
            return cap;
        }
    }
    &x["cap"]
}

/// The setting behind [`cap`], on the Settings page.
pub(crate) fn cap_setting(model: Model<'_>) -> Value {
    let scope = match (cap(model)["scope"].as_str(), &focus(model)[..]) {
        (Some("project"), [one]) if one.contains(char::is_whitespace) => format!("\"{one}\""),
        (Some("project"), [one]) => (*one).to_owned(),
        _ => "global".to_owned(),
    };
    ui::open_tab_at(
        "page:settings:settings",
        &format!("key:{CAP} scope:{scope}"),
    )
}

/// How many days go with the period.
fn span(view: &ViewContext) -> usize {
    match named(Model::of(view).query(), "since", &PERIODS) {
        Some(MONTH) => 30,
        _ => 7,
    }
}

/// The cost of each of the last days, of the projects shown.
pub(crate) fn days(view: &ViewContext) -> Vec<Day> {
    let model = Model::of(view);
    let focus = focus(model);
    let daily = &model.extras()["daily"];
    let dates = daily["dates"].as_array().map_or(&[][..], Vec::as_slice);
    let cost = |at: usize| -> f64 {
        if focus.is_empty() {
            return daily["all"][at].as_f64().unwrap_or(0.0);
        }
        let projects = daily["projects"].as_object().into_iter().flatten();
        projects
            .filter(|(name, _)| shows(&focus, name))
            .filter_map(|(_, costs)| costs[at].as_f64())
            .sum()
    };
    let first = dates.len().saturating_sub(span(view));
    dates
        .iter()
        .enumerate()
        .skip(first)
        .map(|(at, date)| {
            let cost = cost(at);
            Day {
                date: s(date).get(5..).unwrap_or("").to_owned(),
                cost,
                amount: money(cost),
            }
        })
        .collect()
}

// ── beside the table ────────────────────────────────────────────────────────

fn cap_pair(model: Model<'_>) -> Value {
    let cap = cap(model);
    let Some(spent) = cap["spent_usd"].as_f64() else {
        return pair("daily cap", "unknown", None);
    };
    let whose = match (&focus(model)[..], cap["scope"].as_str()) {
        ([], _) => "",
        (_, Some("project")) => " by this project",
        _ => " by all projects",
    };
    let Some(most) = cap["cap_usd"].as_f64() else {
        let text = format!("none; {} spent today{whose}", money(spent));
        return pair("daily cap", text, None);
    };
    let text = format!(
        "{} of {} used today{whose} ({})",
        money(spent),
        money(most),
        percent(spent, most)
    );
    match cap["level"].as_str() {
        Some("reached") => {
            let text = format!("{text}; new background calls are refused");
            pair("daily cap", text, Some("danger"))
        }
        Some("warn") => pair("daily cap", text, Some("warning")),
        _ => pair("daily cap", text, None),
    }
}

pub(crate) fn facts(model: Model<'_>, pick: Option<Pick>) -> Vec<Value> {
    let focus = focus(model);
    let mut out = Vec::new();
    if !focus.is_empty() {
        out.push(pair("focus", focus.join(", "), None));
    }
    if let Some(p) = pick {
        let text = total(model, p.since).map_or_else(
            || "unknown".to_owned(),
            |(n, usd)| format!("{} for {}", money(usd), calls(n)),
        );
        out.push(pair("total", format!("{text}, {}", period(p.since)), None));
    }
    out.push(cap_pair(model));
    match (pick, &focus[..]) {
        (Some(p), [_, ..]) if p.by == "project" => {
            out.push(pair("share", "of the cost of all projects", None));
        }
        (Some(_), [_, _, ..]) => out.push(pair("share", "of the row's own project", None)),
        _ => {}
    }
    out
}

/// Why there are no days to draw, or the component that draws them.
pub(crate) fn chart(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let focus = focus(model);
    let unread = model.extras()["daily"]["unread"].as_array();
    let unread = unread.into_iter().flatten().filter_map(Value::as_str);
    let unread: Vec<&str> = unread
        .filter(|p| !focus.is_empty() && shows(&focus, p))
        .collect();
    let days = days(view);
    if !unread.is_empty() {
        return nothing(format!("could not read the days of {}", unread.join(", ")));
    }
    if days.is_empty() {
        return nothing(if model.loading() {
            "loading…"
        } else {
            "the cost of each day is unknown"
        });
    }
    if days.iter().all(|d| d.cost <= 0.0) {
        return nothing(format!("no agent cost in the last {} days", days.len()));
    }
    let drawn = ui::component(DAYS, &[]);
    if view.surface != Surface::Tui {
        return ui::merge(drawn, json!({ "height": crate::gui::COST }));
    }
    drawn
}

pub(crate) fn chart_title(view: &ViewContext) -> String {
    format!("Cost by day, last {} days", span(view))
}

pub(crate) fn note(model: Model<'_>) -> Option<Value> {
    let note = model.extras()["note"].as_str()?;
    let text = ui::text(format!("Not counted: {note}"), Some("muted"));
    Some(ui::merge(text, json!({ "wrap": true })))
}

fn side(view: &ViewContext, pick: Option<Pick>) -> Value {
    let model = Model::of(view);
    let facts = facts(model, pick);
    // The terminal wraps a value that is too long, given a line to do it in.
    let lines = u16::try_from(facts.len()).unwrap_or(0) + 2;
    let mut children = vec![
        ui::kv(facts),
        block(Some(&chart_title(view)), chart(view), None),
    ];
    children.extend(note(model));
    if view.surface == Surface::Gui {
        return block(None, col(children, Vec::new()), None);
    }
    let half = if view.size.height < 28.0 { 9 } else { 14 };
    let sizes = vec![len(lines), len(half), fill(1)];
    block(None, col(children, sizes), None)
}

// ── the table ───────────────────────────────────────────────────────────────

fn columns(model: Model<'_>, by: &str) -> Vec<String> {
    let mut out = vec![by.to_owned()];
    if by != "project" && focus(model).len() > 1 {
        out.push("project".to_owned());
    }
    out.extend(["calls", "cost", "share"].map(str::to_owned));
    out
}

pub(crate) fn empty_text(view: &ViewContext, since: &str) -> String {
    let model = Model::of(view);
    if model.total() == 0 {
        return "no agent calls in 30 days: start a review to see its cost".to_owned();
    }
    if !rest(model.query()).is_empty() {
        return "nothing matches the query".to_owned();
    }
    match since {
        MONTH => "no agent calls in the last 30 days".to_owned(),
        // A phone's toolbar says how to change it.
        "today" if ui::on_phone(view) => "no agent calls today".to_owned(),
        _ if ui::on_phone(view) => format!("no agent calls in the {}", period(since)),
        "today" => "no agent calls today: p shows a longer period".to_owned(),
        _ => format!(
            "no agent calls in the {}: p shows another period",
            period(since)
        ),
    }
}

/// What shows in place of the rows while the query is not one to show.
pub(crate) fn instead(view: &ViewContext, pick: Option<Pick>) -> Option<Value> {
    let model = Model::of(view);
    // The table is what says that it loads, or why it could not.
    if model.loading() || model.failed() {
        return None;
    }
    if follow(view).is_some() {
        return Some(ui::component(FOLLOW, &[]));
    }
    // Rows of several groupings under each other would count every call again.
    pick.is_none().then(|| {
        nothing(if ui::on_phone(view) {
            "pick what to group by and a period"
        } else {
            "the query must name one by:, since: and scope:; l sets them"
        })
    })
}

fn table(view: &ViewContext, pick: Option<Pick>) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    if let Some(text) = instead(view, pick) {
        return block(Some("Costs"), text, None);
    }
    let Some(p) = pick else {
        return block(
            Some("Costs"),
            ui::table("no agent calls", TableOpts::default()),
            None,
        );
    };
    let table = ui::table(
        &empty_text(view, p.since),
        TableOpts {
            columns: Some(columns(model, p.by)),
            align: gui.then_some("left"),
            ..TableOpts::default()
        },
    );
    let title = format!("By {}, {} ({})", p.by, period(p.since), model.shown());
    let main = block(Some(&title), table, None);
    if gui && model.focused().is_some() {
        let inspect = button("Inspect", inspect(view));
        return ui::with_actions(main, ui::toolbar(vec![inspect]), true);
    }
    main
}

/// The groupings and periods, the shown ones marked (terminal).
fn switches(pick: Option<Pick>) -> Value {
    let mut out = Vec::new();
    let mut add = |names: &[&str], on: Option<&str>| {
        for name in names {
            out.push(if on == Some(*name) {
                json!({ "text": format!("[{name}]"), "tone": "info", "bold": true })
            } else {
                json!({ "text": format!(" {name} "), "dim": true })
            });
        }
    };
    add(&GROUPS, pick.map(|p| p.by));
    add(&["·"], None);
    add(&PERIODS, pick.map(|p| p.since));
    ui::spans(out)
}

/// What to pick from: a label, whether it is the one shown, and the effect that shows it.
type Choices = Vec<(String, bool, Value)>;

/// The groupings and the periods.
pub(crate) fn choices(view: &ViewContext, pick: Option<Pick>) -> (Choices, Choices) {
    let model = Model::of(view);
    let (by, since) = pick.map_or(DEFAULT, |p| (p.by, p.since));
    let kept = rest(model.query());
    let groups = GROUPS.iter().map(|g| {
        let on = pick.is_some_and(|p| p.by == *g);
        let query = query(model, g, since, &[]);
        ((*g).to_owned(), on, json!({ "query": query }))
    });
    let periods = PERIODS.iter().map(|p| {
        let on = pick.is_some_and(|now| now.since == *p);
        let mut label = period(p).to_owned();
        label[..1].make_ascii_uppercase();
        let query = query(model, by, p, &kept);
        (label, on, json!({ "query": query }))
    });
    (groups.collect(), periods.collect())
}

/// The same as buttons, and the way to the cap (desktop).
fn toolbar(view: &ViewContext, pick: Option<Pick>) -> Option<Value> {
    let choice = |label: &str, on: bool, effect: Value| {
        let mut b = button(label, effect);
        if on {
            b["variant"] = json!("primary");
        }
        b
    };
    let (groups, periods) = choices(view, pick);
    let groups = groups.into_iter();
    let mut items: Vec<Value> = groups
        .map(|(g, on, effect)| choice(&format!("By {g}"), on, effect))
        .collect();
    let periods = periods.into_iter();
    items.extend(periods.map(|(label, on, effect)| choice(&label, on, effect)));
    items.push(button("Daily cap…", cap_setting(Model::of(view))));
    ui::toolbar(items)
}

pub(crate) fn detail(r: &Value) -> Value {
    let by = s(&r["by"]);
    let mut pairs = vec![pair(&by, s(&r[&by]), None)];
    if by != "project" {
        let project = Some(s(&r["project"])).filter(|p| !p.is_empty());
        let project = project.unwrap_or_else(|| "all together".to_owned());
        pairs.push(pair("project", project, None));
    }
    pairs.push(pair("period", period(&s(&r["since"])), None));
    let error = s(&r["error"]);
    if !error.is_empty() {
        pairs.push(pair("error", error, Some("danger")));
        return ui::kv(pairs);
    }
    let number = |k: &str| ui::num(&r[k]).unwrap_or(0.0);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count"
    )]
    let count = |k: &str| digits(number(k) as u64);
    let usd = number("usd");
    let each = usd / number("calls").max(1.0);
    pairs.extend([
        pair("cost", money(usd), None),
        pair("share", s(&r["share"]), None),
        pair("calls", count("calls"), None),
        pair("per call", money(each), None),
        pair("tokens in", count("input_tokens"), None),
        pair("tokens out", count("output_tokens"), None),
        pair("cache read", count("cache_read_tokens"), None),
        pair("cache write", count("cache_write_tokens"), None),
    ]);
    ui::kv(pairs)
}

// ── page ────────────────────────────────────────────────────────────────────

fn body(view: &ViewContext, pick: Option<Pick>) -> Value {
    let table = table(view, pick);
    if view.surface == Surface::Gui {
        return ui::split("h", 0.6, table, side(view, pick));
    }
    if view.size.width >= STACK_UNDER {
        return ui::split("h", 0.55, table, side(view, pick));
    }
    let model = Model::of(view);
    let facts = facts(model, pick);
    let lines = u16::try_from(facts.len()).unwrap_or(0);
    let mut children = vec![ui::kv(facts), table];
    let mut sizes = vec![len(lines), fill(1)];
    if view.size.height >= SHORT_UNDER {
        children.push(block(Some(&chart_title(view)), chart(view), None));
        sizes.push(len(8));
        if let Some(note) = note(model) {
            children.push(note);
            sizes.push(len(3));
        }
    }
    col(children, sizes)
}

fn is_open(view: &ViewContext) -> bool {
    ViewState::of(view).bool("detail") == Some(true)
}

fn inspect(view: &ViewContext) -> Value {
    ViewState::of(view).set(json!({ "detail": !is_open(view) }))
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let pick = pick(model.query());
    let page = ui::page(ui::Page {
        header: (!gui).then(|| switches(pick)),
        main: body(view, pick),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..ui::Page::default()
    });
    let toolbar = gui.then(|| toolbar(view, pick)).flatten();
    let page = ui::with_toolbar(toolbar, page);
    ui::prune(match model.focused().filter(|_| is_open(view)) {
        Some(r) => ui::overlay(page, detail(r), None, None, Some("Agent calls")),
        None => page,
    })
}

// ── keys ────────────────────────────────────────────────────────────────────

/// Where a query that names no grouping goes on from.
const DEFAULT: (&str, &str) = ("action", "7d");

fn step(values: &[&'static str; 4], now: &str, by: usize) -> &'static str {
    let at = values.iter().position(|v| *v == now).unwrap_or(0);
    values[(at + by) % values.len()]
}

pub(crate) fn run_command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let model = Model::of(view);
    let pick = pick(model.query());
    let turn = |by: usize| {
        let (now, since) = pick.map_or(DEFAULT, |p| (p.by, p.since));
        // From a query of one's own the first press only leads back.
        let by = if pick.is_some() { by } else { 0 };
        json!({ "query": query(model, step(&GROUPS, now, by), since, &[]) })
    };
    let effects = match name {
        "inspect" => on_row(view, "row", |_| inspect(view)),
        "close" => ui::dismiss(view, is_open(view)),
        "next" => turn(1),
        "prev" => turn(GROUPS.len() - 1),
        "period" => {
            let (by, since) = pick.map_or(DEFAULT, |p| (p.by, p.since));
            let rest = if pick.is_some() {
                rest(model.query())
            } else {
                Vec::new()
            };
            json!({ "query": query(model, by, step(&PERIODS, since, 1), &rest) })
        }
        "cap" => cap_setting(model),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    };
    Ok(ui::prune(effects))
}
