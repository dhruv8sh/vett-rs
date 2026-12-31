//! Both surfaces' views and keys.

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, copy, detail_open, dismiss, draft_wizard,
    empty, field_spec, form, group_menu, link, merge, nothing, notify, on_one, on_phone, on_row,
    on_rows, open, open_url, page, pair, prune, s, sort_menu, table, title, toolbar, v,
    with_toolbar,
};

use super::{TAB, mobile};
use crate::filters::{self, Filter};
use crate::{issue_text, milestones, prs, tasks};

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

/// What the rows can be put under: what it is called, its field.
const GROUPS: [(&str, &str); 6] = [
    ("Project", "project"),
    ("Milestone", "milestone"),
    ("Assignee", "assignees"),
    ("Author", "author"),
    ("Work", "work"),
    ("Board status", "status"),
];

/// The orders to choose from: what it is called, its `sort:`.
const ORDERS: [(&str, &str); 8] = [
    ("Recently updated", "updated-desc"),
    ("Longest untouched", "updated-asc"),
    ("Highest number", "number-desc"),
    ("Lowest number", "number-asc"),
    ("Title", "title-asc"),
    ("Project", "project-asc"),
    ("Author", "author-asc"),
    ("Milestone", "milestone-asc"),
];

/// The filters with a list of values.
pub(super) const MENUS: [Filter; 5] = [
    Filter {
        label: "Assignee",
        field: "assignees",
        words: &["assignee", "assignees"],
        names: &[],
    },
    Filter {
        label: "Author",
        field: "author",
        words: &["author", "by"],
        names: &[],
    },
    Filter {
        label: "Label",
        field: "labels",
        words: &["label", "labels"],
        names: &[],
    },
    Filter {
        label: "Milestone",
        field: "milestone",
        words: &["milestone"],
        names: &[],
    },
    Filter {
        label: "Status",
        field: "status",
        words: &["status"],
        names: &[],
    },
];

/// Command, key, short name, help, and whether it acts on the highlighted issue.
const KEYS: [(&str, &str, &str, &str, bool); 14] = [
    (
        "inspect",
        "enter",
        "inspect",
        "open the issue: description, comments, parent and blockers; again closes it",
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
        .chain([tasks::key(TAB)])
        .collect()
}

fn cell(r: &Value, key: &str) -> String {
    s(&r[key])
}

/// `owner/name#12`.
fn reference(r: &Value) -> String {
    format!("{}#{}", cell(r, "repo"), cell(r, "number"))
}

/// The issue the query asks for, as going to one does (`repo:o/web number:12`), when it is not
/// among the open ones: its name and where it is.
fn elsewhere(model: Model<'_>) -> Option<(String, String)> {
    if model.loading() || !model.rows().is_empty() {
        return None;
    }
    let word = |key: &str| model.query().split(' ').find_map(|w| w.strip_prefix(key));
    let (repo, number) = (word("repo:")?, word("number:")?);
    number.parse::<u64>().ok()?;
    let url = format!("https://github.com/{repo}/issues/{number}");
    Some((format!("{repo}#{number}"), url))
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

/// The counts, then what is missing from the rows.
pub(super) fn header(model: Model<'_>) -> Value {
    vett_ui::counts_noted(model, &RULES)
}

pub(super) fn empty_text(view: &ViewContext) -> String {
    let model = Model::of(view);
    let query = model.query();
    let phone = on_phone(view);
    let rest = |key: &str, tick: &str, what: &str| {
        if phone {
            format!("untick {tick} for {what}")
        } else {
            format!("{key} shows {what}")
        }
    };
    if let Some((issue, _)) = elsewhere(model) {
        let how = if view.surface == Surface::Tui {
            "o opens it"
        } else {
            "open it"
        };
        return format!("{issue} is not among the open issues: {how} on GitHub");
    }
    if model.total() > 0 {
        return if has(query, "is:ready") {
            format!(
                "nothing here is ready to start: {}",
                rest("s", "Ready to start", "the rest")
            )
        } else if has(query, "is:blocked") {
            format!(
                "nothing here is blocked: {}",
                rest("b", "Blocked", "the rest")
            )
        } else if has(query, "is:mine") {
            format!(
                "no open issues assigned to you: {}",
                rest("a", "Mine", "everyone's")
            )
        } else {
            vett_ui::empty_text(model, "")
        };
    }
    if model.extras()["projects"] == json!([]) {
        return "no GitHub repository yet: add a project with one on the Project List tab"
            .to_owned();
    }
    let new = if phone { "New issue" } else { "n" };
    format!("no open issues: {new} creates one")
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

pub(super) fn detail(view: &ViewContext) -> Value {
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
        pair("task", cell(r, "task"), None),
        pair("author", cell(r, "author"), None),
        pair("URL", cell(r, "url"), None),
    ]);
    issue_text::pane(view, r, &format!("Issue {}", reference(r)), pairs)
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
        field_spec("description", "what is it about", "area", json!({})),
        text("labels", milestones::LABELS),
        text("milestone", "milestone"),
    ];
    let form = form("new", fields, "Create issue", "new", None);
    block(Some("New issue"), form, None)
}

pub(super) fn wizard(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let state = ViewState::of(view);
    let mode = state.mode()?;
    if mode == "new" {
        return Some(new_issue(model));
    }
    let r = match model.target() {
        Some(r) => r,
        None if matches!(mode, "comment" | "blocker") || model.action_rows().is_empty() => {
            return None;
        }
        None => &Value::Null,
    };
    let (fields, label) = match mode {
        "assign" => (prs::assign_fields(), "Assign"),
        "comment" => (prs::comment_fields(), "Post comment"),
        _ => milestones::item_fields(r, mode)?,
    };
    let what = model.about(reference, "issue");
    let now = |key: &str| {
        if empty(&r[key]) {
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

/// Opens the wizard `mode`, which takes one issue or every selected one.
pub(super) fn open_form(view: &ViewContext, mode: &str) -> Value {
    let opens = |r: &Value| open(view, mode, values(r, mode));
    if matches!(mode, "comment" | "blocker") {
        on_one(view, "issue", opens)
    } else {
        on_rows(view, "issue", opens)
    }
}

/// The prefill of the wizard `mode`.
fn values(r: &Value, mode: &str) -> Value {
    match mode {
        "milestone" => json!({ "milestone": cell(r, "milestone") }),
        "parent" => json!({ "parent": cell(r, "parent") }),
        "blocker" => json!({ "by": "", "blocked": true }),
        "comment" => json!({ "body": "" }),
        "assign" => json!({ "add": "" }),
        _ => json!({ "edit": "" }),
    }
}

// ---------------------------------------------------------------- pages

/// Opens the form of a new issue, or says why there is none.
fn open_new(view: &ViewContext) -> Value {
    if Model::of(view).extras()["projects"] == json!([]) {
        return notify(empty_text(view));
    }
    let empty = json!({ "title": "", "description": "", "labels": "", "milestone": "" });
    open(view, "new", empty)
}

/// The form with the issue an agent drafted.
pub(super) fn drafted(view: &ViewContext) -> Option<Value> {
    draft_wizard(view, CONFIRM, "The drafted issue", "Create issue", "new")
}

/// What the highlighted issue can do (desktop and phone).
pub(super) fn actions(view: &ViewContext) -> Vec<Value> {
    let Some(r) = Model::of(view).focused() else {
        return Vec::new();
    };
    let opens = |label: &str, mode: &str| button(label, open_form(view, mode));
    let mut items = Vec::new();
    if !issue_text::shown(view, detail_open(view)) {
        let load = json!({ "action": issue_text::ACTION, "rows": [r["id"]] });
        items.push(merge(
            button("Show description", load),
            json!({ "variant": "primary" }),
        ));
    }
    if !(on_phone(view) && mobile::others_selected(view)) {
        items.extend([
            opens("Comment…", "comment"),
            opens("Assign…", "assign"),
            opens("Set milestone…", "milestone"),
            opens("Edit labels…", "labels"),
            opens("Set parent…", "parent"),
            opens("Edit blockers…", "blocker"),
        ]);
    }
    items.extend(tasks::go(r));
    items.extend([
        button("Copy URL", copy(&cell(r, "url"))),
        link("Open on GitHub", cell(r, "url")),
    ]);
    items
}

/// A new issue and the quick filters (desktop and phone).
pub(super) fn tools(view: &ViewContext) -> Vec<Value> {
    let query = Model::of(view).query();
    let mut items = vec![merge(
        button("New issue…", open_new(view)),
        json!({ "variant": "primary" }),
    )];
    if let Some((issue, url)) = elsewhere(Model::of(view)) {
        items.push(link(format!("Open {issue} on GitHub"), url));
    }
    items.extend(FILTERS.iter().map(|(_, term, instead, label)| {
        let effect = json!({ "query": toggled(query, term, instead) });
        vett_ui::filter(label, has(query, term), effect)
    }));
    items.push(group_menu(view, &GROUPS));
    items.push(sort_menu(view, &ORDERS));
    items.extend(filters::menus(view, &MENUS));
    items
}

pub(crate) fn render(view: &ViewContext) -> Value {
    if on_phone(view) {
        return mobile::render(view);
    }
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
            table(&empty_text(view), opts),
            None,
        ),
        detail: detail_open(view).then(|| detail(view)),
        // Text wants more room than facts.
        ratio: issue_text::shown(view, detail_open(view)).then_some(0.5),
        actions: gui.then(|| toolbar(actions(view))).flatten(),
        wizard: drafted(view).or_else(|| wizard(view)),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui.then(|| toolbar(tools(view))).flatten();
    prune(with_toolbar(top, body))
}

// ---------------------------------------------------------------- keys

pub(crate) fn command(host: &Host, name: &str, view: &ViewContext) -> Result<Value, Error> {
    if let Some(effects) = filter(view, name) {
        return Ok(effects);
    }
    let on_issue = |f: &dyn Fn(&Value) -> Value| on_row(view, "issue", f);
    Ok(prune(match name {
        "inspect" => issue_text::inspect(host, view, detail_open(view))?,
        "close" => dismiss(view, detail_open(view)),
        "open" => match elsewhere(Model::of(view)) {
            Some((_, url)) => open_url(&url),
            None => on_issue(&|r| open_url(&cell(r, "url"))),
        },
        "task" => on_issue(&tasks::show),
        "copy_url" => on_issue(&|r| copy(&cell(r, "url"))),
        "new" => open_new(view),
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
