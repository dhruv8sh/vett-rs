//! Both surfaces' views and keys.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, copy, counts, detail_open, dismiss,
    draft_wizard, empty, field_spec, form, kv, link, merge, nothing, notify, on_row, open,
    open_url, page, pair, prune, s, table, title, toolbar, v, with_toolbar,
};

use super::TAB;
use crate::{milestones, prs};

/// The wizard showing a drafted issue.
pub(crate) const CONFIRM: &str = "new_confirm";

const RULES: [(&str, &str, &str); 2] = [
    ("ready", "Ready", "success"),
    ("blocked", "Blocked", "warning"),
];

/// Command, its query term, the terms it replaces, and its button.
const FILTERS: [(&str, &str, &[&str], &str); 3] = [
    ("ready", "is:ready", &["is:blocked"], "Ready to start"),
    ("mine", "is:mine", &[], "Mine"),
    ("blocked", "is:blocked", &["is:ready"], "Blocked"),
];

/// Command, key, short name, help, and whether it acts on the highlighted issue.
const KEYS: [(&str, &str, &str, &str, bool); 14] = [
    (
        "inspect",
        "enter",
        "inspect",
        "show or hide the issue's details: parent, blockers and what it blocks",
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
        "new",
        "n",
        "new",
        "new issue (the agent can draft it)",
        false,
    ),
    (
        "ready",
        "s",
        "ready",
        "show only issues that can start now, or all",
        false,
    ),
    (
        "mine",
        "a",
        "mine/all",
        "show only issues assigned to you, or everyone's",
        false,
    ),
    (
        "blocked",
        "b",
        "blocked",
        "show only issues that wait for another one, or all",
        false,
    ),
    ("open", "o", "open", "open the issue in the browser", true),
    (
        "copy_url",
        "y",
        "copy url",
        "copy the issue's URL to the clipboard",
        true,
    ),
    (
        "labels",
        "L",
        "labels",
        "add or remove labels of the selected issues",
        true,
    ),
    (
        "milestone",
        "m",
        "milestone",
        "set the milestone of the selected issues",
        true,
    ),
    (
        "assign",
        "A",
        "assign",
        "add assignees to the selected issues",
        true,
    ),
    (
        "comment",
        "c",
        "comment",
        "post a comment on the issue",
        true,
    ),
    (
        "blocker",
        "B",
        "blockers",
        "add or remove an issue that blocks this one",
        true,
    ),
    (
        "parent",
        "P",
        "parent",
        "make the selected issues sub-issues of another one",
        true,
    ),
];

pub(crate) fn commands() -> Vec<Command> {
    KEYS.iter()
        .map(|(name, key, short, help, on_item)| {
            vett_ui::command(TAB, name, key, short, help, *on_item)
        })
        .collect()
}

fn cell(r: &Value, key: &str) -> String {
    s(&r[key])
}

/// `owner/name#12`.
fn reference(r: &Value) -> String {
    format!("{}#{}", cell(r, "repo"), cell(r, "number"))
}

// ---------------------------------------------------------------- filters

fn has(query: &str, term: &str) -> bool {
    query.split(' ').any(|w| w == term)
}

/// `query` with `term` in place of `instead`, or without it when it is there.
fn toggled(query: &str, term: &str, instead: &[&str]) -> String {
    let mut words: Vec<&str> = query
        .split(' ')
        .filter(|w| !w.is_empty() && *w != term && !instead.contains(w))
        .collect();
    if !has(query, term) {
        words.insert(0, term);
    }
    words.join(" ")
}

/// The effect of the filter `name`.
fn filter(view: &ViewContext, name: &str) -> Option<Value> {
    let (_, term, instead, _) = FILTERS.iter().find(|f| f.0 == name)?;
    let query = toggled(Model::of(view).query(), term, instead);
    Some(json!({ "query": query }))
}

// ---------------------------------------------------------------- panes

/// What the last load could not get.
fn notes(model: Model<'_>) -> Vec<String> {
    let notes = model.extras()["notes"].as_array();
    notes.into_iter().flatten().map(s).collect()
}

/// The counts, then what is missing from the rows.
fn header(model: Model<'_>) -> Value {
    let mut line = counts(model, &RULES);
    let notes = notes(model);
    if let (Some(first), Some(spans)) = (notes.first(), line["spans"].as_array_mut()) {
        if RULES.iter().all(|(rule, ..)| model.rule_count(rule) == 0) {
            spans.clear();
        } else {
            spans.push(json!({ "text": "  " }));
        }
        let more = match notes.len() - 1 {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        spans.push(json!({ "text": format!("{first}{more}"), "tone": "warning" }));
    }
    line
}

fn empty_text(model: Model<'_>) -> String {
    let query = model.query();
    if model.total() > 0 {
        return if has(query, "is:ready") {
            "nothing here is ready to start: s shows the rest".to_owned()
        } else if has(query, "is:blocked") {
            "nothing here is blocked: b shows the rest".to_owned()
        } else if has(query, "is:mine") {
            "no open issues assigned to you: a shows everyone's".to_owned()
        } else {
            vett_ui::empty_text(model, "")
        };
    }
    if model.extras()["projects"] == json!([]) {
        return "no GitHub repository yet: add a project with one on the Project List tab"
            .to_owned();
    }
    "no open issues: n creates one".to_owned()
}

/// The columns that fit. The detail pane shows the rest.
fn columns(view: &ViewContext) -> Option<Vec<String>> {
    if let Some(few) = vett_ui::beside_detail(view, detail_open(view), &["number", "title"]) {
        return Some(few);
    }
    if view.surface == Surface::Gui || (view.size.width >= 140.0 && !detail_open(view)) {
        return None;
    }
    let keys: &[&str] = if view.size.width >= 100.0 && !detail_open(view) {
        &[
            "number",
            "title",
            "project",
            "milestone",
            "status",
            "blocked_by",
            "updated",
        ]
    } else {
        &["number", "title", "project", "blocked_by", "updated"]
    };
    Some(keys.iter().map(|k| (*k).to_owned()).collect())
}

/// One line per item of the list `cell`; the key is on the first.
fn lines(key: &str, cell: &Value, tone: Option<&str>) -> Vec<Value> {
    let items = v(cell);
    let items = items.as_array().into_iter().flatten().enumerate();
    items
        .map(|(i, item)| pair(if i == 0 { key } else { "" }, s(item), tone))
        .collect()
}

fn work(r: &Value) -> (&'static str, Option<&'static str>) {
    match cell(r, "work").as_str() {
        "ready" => ("ready to start", Some("success")),
        "blocked" => ("blocked", Some("warning")),
        "in_progress" => ("in progress", Some("info")),
        "epic" => ("has open sub-issues", None),
        _ => ("unknown: its blockers could not be loaded", Some("muted")),
    }
}

fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(Some("Issue"), nothing("no issue selected"), None);
    };
    let or = |key: &str, none: &str| {
        if empty(&r[key]) {
            none.to_owned()
        } else {
            cell(r, key)
        }
    };
    let (state, tone) = work(r);
    let mut pairs = vec![
        pair("title", cell(r, "title"), None),
        pair("work", state, tone),
        pair("parent", cell(r, "parent_text"), None),
    ];
    pairs.extend(lines("blocked by", &r["blockers"], Some("warning")));
    pairs.extend(lines("blocks", &r["blocking"], Some("info")));
    pairs.extend([
        pair("project", cell(r, "project"), None),
        pair("assignees", or("assignees", "nobody"), None),
        pair("milestone", or("milestone", "none"), None),
        pair("labels", or("labels", "none"), None),
        pair("board", or("status", "not on a board"), None),
        pair("PRs", cell(r, "prs"), None),
        pair("author", cell(r, "author"), None),
        pair("URL", cell(r, "url"), None),
    ]);
    block(Some(&format!("Issue {}", reference(r))), kv(pairs), None)
}

// ---------------------------------------------------------------- wizards

/// The projects a new issue can go to: the highlighted issue's, the focused ones, then the
/// others.
fn projects(model: Model<'_>) -> Vec<String> {
    let listed = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().map(s).collect() };
    let mut out: Vec<String> = Vec::new();
    let registered = listed(&model.extras()["projects"]);
    let focused = listed(&model.0["focus"]);
    for p in model
        .focused()
        .map(|r| cell(r, "project"))
        .into_iter()
        .chain(focused.into_iter().filter(|p| registered.contains(p)))
        .chain(registered.iter().cloned())
    {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn new_issue(model: Model<'_>) -> Value {
    let projects = projects(model);
    let text = |key, label| field_spec(key, label, "text", json!({}));
    let fields = vec![
        field_spec(
            "project",
            "project",
            "select",
            // A select submits only a value it was given.
            json!({ "options": projects, "value": projects.first(), "required": true }),
        ),
        text("title", "title (empty: the agent drafts the issue)"),
        text("description", "what is it about"),
        text("labels", "labels"),
        text("milestone", "milestone"),
    ];
    let form = form("new", fields, "Create issue", "new", None);
    block(Some("New issue"), form, None)
}

fn wizard(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let state = ViewState::of(view);
    let mode = state.mode()?;
    if mode == "new" {
        return Some(new_issue(model));
    }
    let r = target(model)?;
    let (fields, label) = match mode {
        "assign" => (prs::assign_fields(), "Assign"),
        "comment" => (prs::comment_fields(), "Post comment"),
        _ => milestones::item_fields(r, mode)?,
    };
    let n = model.action_rows().len();
    let what = if n > 1 {
        format!("{n} issues")
    } else {
        reference(r)
    };
    let now = |key: &str| {
        if n > 1 || empty(&r[key]) {
            String::new()
        } else {
            format!(": {}", cell(r, key))
        }
    };
    let heading = match mode {
        "milestone" => format!("Milestone of {what}"),
        "labels" => format!("Labels of {what}{}", now("labels")),
        "assign" => format!("Assign {what}{}", now("assignees")),
        "parent" => format!("Parent of {what}"),
        "comment" => format!("Comment on {what}"),
        _ => format!("Blockers of {what}{}", now("blocked_by")),
    };
    Some(block(
        Some(&heading),
        form(mode, fields, label, mode, None),
        None,
    ))
}

/// The issue a form is about: the one selected, else the highlighted one.
fn target(model: Model<'_>) -> Option<&Value> {
    match model.selected().as_slice() {
        [id] => model.row(id),
        _ => None,
    }
    .or_else(|| model.focused())
}

/// Opens the wizard `mode`, which takes one issue or every selected one.
fn open_form(view: &ViewContext, mode: &str) -> Value {
    let model = Model::of(view);
    let Some(r) = target(model) else {
        return notify("no issue selected");
    };
    if matches!(mode, "comment" | "blocker") && model.action_rows().len() > 1 {
        return notify(format!("{mode} takes one issue: esc clears the selection"));
    }
    open(view, mode, values(r, mode))
}

/// The prefill of the wizard `mode`.
fn values(r: &Value, mode: &str) -> Value {
    match mode {
        "milestone" => json!({ "milestone": cell(r, "milestone") }),
        "parent" => json!({ "parent": cell(r, "parent") }),
        "blocker" => json!({ "blocked": true }),
        _ => json!({}),
    }
}

// ---------------------------------------------------------------- pages

/// What the highlighted issue can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let opens = |label: &str, mode: &str| button(label, open_form(view, mode));
    toolbar(vec![
        opens("Comment…", "comment"),
        opens("Assign…", "assign"),
        opens("Set milestone…", "milestone"),
        opens("Edit labels…", "labels"),
        opens("Set parent…", "parent"),
        opens("Edit blockers…", "blocker"),
        button("Copy URL", copy(&cell(r, "url"))),
        link("Open on GitHub", cell(r, "url")),
    ])
}

/// A new issue and the quick filters (desktop).
fn tools(view: &ViewContext) -> Option<Value> {
    let query = Model::of(view).query();
    let mut items = vec![merge(
        button("New issue…", open(view, "new", json!({}))),
        json!({ "variant": "primary" }),
    )];
    items.extend(FILTERS.iter().map(|(_, term, instead, label)| {
        let label = if has(query, term) {
            format!("✔ {label}")
        } else {
            (*label).to_owned()
        };
        button(&label, json!({ "query": toggled(query, term, instead) }))
    }));
    toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let opts = TableOpts {
        columns: columns(view),
        align: Some("left"),
        ..TableOpts::default()
    };
    let body = page(Page {
        header: Some(header(model)),
        main: block(
            Some(&title(model, model.query())),
            table(&empty_text(model), opts),
            None,
        ),
        detail: detail_open(view).then(|| detail(view)),
        actions: gui.then(|| actions(view)).flatten(),
        wizard: draft_wizard(view, CONFIRM, "The drafted issue", "Create issue", "new")
            .or_else(|| wizard(view)),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui.then(|| tools(view)).flatten();
    prune(with_toolbar(top, body))
}

// ---------------------------------------------------------------- keys

pub(crate) fn command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    if let Some(effects) = filter(view, name) {
        return Ok(effects);
    }
    let on_issue = |f: &dyn Fn(&Value) -> Value| on_row(view, "issue", f);
    Ok(prune(match name {
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "close" => dismiss(view, detail_open(view)),
        "open" => on_issue(&|r| open_url(&cell(r, "url"))),
        "copy_url" => on_issue(&|r| copy(&cell(r, "url"))),
        "new" => {
            if Model::of(view).extras()["projects"] == json!([]) {
                return Ok(notify(empty_text(Model::of(view))));
            }
            open(view, "new", json!({}))
        }
        "labels" | "milestone" | "assign" | "comment" | "blocker" | "parent" => {
            open_form(view, name)
        }
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
