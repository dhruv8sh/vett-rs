//! The terminal's and the desktop's views and keys: the stacks, a detail pane and the
//! merge form.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, Page, TableOpts, ViewState, block, button, col, detail_open, empty,
    field_spec, fill, kv, len, link, notify, on_row, pair, s, text, truthy,
};

use super::TAB;
use super::model::batch;
use crate::merge_method::{self, METHODS};

pub(super) const RULES: [(&str, &str, &str); 3] = [
    ("looped", "Loop", "danger"),
    ("holds", "Holds up", "warning"),
    ("conflict", "Conflict", "danger"),
];

/// How many of the projects that could not be read are named.
const PROBLEMS: usize = 2;

pub(crate) fn commands() -> Vec<Command> {
    [
        (
            "inspect",
            "enter",
            "inspect",
            "show or hide the PR's place in its stack",
            true,
        ),
        (
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        ("open", "o", "open", "open the PR in the browser", true),
        (
            "copy_url",
            "y",
            "copy url",
            "copy the PR's URL to the clipboard",
            true,
        ),
        (
            "go_to_pr",
            "V",
            "go to PR",
            "show the PR on the Pull requests page",
            true,
        ),
        (
            "merge",
            "M",
            "merge",
            "merge the PR and those below it, bottom first (asks first)",
            true,
        ),
    ]
    .into_iter()
    .map(|(name, key, short, help, on_item)| ui::command(TAB, name, key, short, help, on_item))
    .collect()
}

/// `owner/name#12`.
pub(super) fn reference(r: &Value) -> String {
    format!("{}#{}", s(&r["repo"]), s(&r["number"]))
}

// ---------------------------------------------------------------- detail

fn place(r: &Value) -> String {
    let on_top = match ui::num(&r["on_top"]).unwrap_or(0.0) {
        n if n > 1.0 => format!("{n} build on it"),
        n if n > 0.0 => "1 builds on it".into(),
        _ => "the top".into(),
    };
    if empty(&r["below"]) {
        format!("the bottom; {on_top}")
    } else {
        format!("above {}; {on_top}", s(&r["below"]))
    }
}

/// The list says that a pull request conflicts, never that it is merely behind its base.
fn rebase(r: &Value) -> (String, Option<&'static str>) {
    let base = s(&r["base"]);
    match s(&r["mergeable"]).as_str() {
        "conflicting" => (format!("needed: it conflicts with {base}"), Some("danger")),
        "mergeable" => (
            format!("no conflicts with {base}; it may be behind it"),
            None,
        ),
        _ => (
            "GitHub has not said whether it conflicts".into(),
            Some("muted"),
        ),
    }
}

/// What there is to say about `r`.
pub(super) fn facts(r: &Value) -> Value {
    let ci = s(&r["ci"]);
    let review = s(&r["review"]);
    let (rebase, rebase_tone) = rebase(r);
    let same = if empty(&r["same_head"]) {
        String::new()
    } else {
        format!(
            "{} come from a branch named {}: the newest is taken as the one below",
            s(&r["same_head"]),
            s(&r["base"])
        )
    };
    let why = |on: &str| {
        if truthy(&r[on]) {
            s(&r["why"])
        } else {
            String::new()
        }
    };
    kv(vec![
        pair("title", s(&r["title"]), None),
        pair("holds up", why("holds"), Some("warning")),
        pair("waits for", why("waits"), Some("warning")),
        pair("place", place(r), None),
        pair(
            "branch",
            format!("{} → {}", s(&r["branch"]), s(&r["base"])),
            None,
        ),
        pair("unsure", same, Some("warning")),
        pair("rebase", rebase, rebase_tone),
        pair("stage", s(&r["stage"]), None),
        pair(
            "CI",
            if ci == "none" {
                "no checks".into()
            } else {
                ci.clone()
            },
            match ci.as_str() {
                "failure" => Some("danger"),
                "pending" => Some("warning"),
                "success" => Some("success"),
                _ => Some("muted"),
            },
        ),
        pair("failing", s(&r["failed"]), Some("danger")),
        pair(
            "review",
            review.clone(),
            match review.as_str() {
                "changes_requested" => Some("warning"),
                "approved" => Some("success"),
                _ => None,
            },
        ),
        pair("changes by", s(&r["changes_by"]), Some("warning")),
        pair("no merge", s(&r["no_merge"]), Some("muted")),
        pair("author", s(&r["author"]), None),
        pair("url", s(&r["url"]), None),
    ])
}

fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(
            Some("Pull request"),
            ui::nothing("no pull request selected"),
            None,
        );
    };
    let pairs = facts(r);
    let body = if view.surface == Surface::Gui {
        pairs
    } else {
        let merge = if empty(&r["no_merge"]) {
            " · M merge"
        } else {
            ""
        };
        col(
            vec![
                pairs,
                text(
                    format!("o open · y copy url · V pull request{merge}"),
                    Some("muted"),
                ),
            ],
            vec![fill(1), len(2)],
        )
    };
    block(Some(&format!("PR {}", reference(r))), body, None)
}

// ---------------------------------------------------------------- merging

/// The one row a merge takes: the selected one, else the highlighted one.
fn target(view: &ViewContext) -> Result<&Value, String> {
    if Model::of(view).action_rows().len() > 1 {
        return Err("select one pull request: those below it are merged with it".into());
    }
    ui::the_one(view, "pull request")
}

fn merge_title(r: &Value) -> String {
    let batch = batch(r);
    let repo = s(&r["repo"]);
    match batch.as_slice() {
        [one] => format!("Merge {repo}{one}?"),
        few if few.len() <= 4 => format!("Merge {repo} {}, in this order?", few.join(", ")),
        many => format!(
            "Merge {repo} {} to {}, {} in all, bottom first?",
            many[0],
            many[many.len() - 1],
            many.len()
        ),
    }
}

/// The same form as on the Pull requests page, always with what is below.
pub(super) fn wizard(view: &ViewContext) -> Option<Value> {
    if ViewState::of(view).mode()? != "merge" {
        return None;
    }
    let r = target(view).ok()?;
    let fields = vec![
        field_spec(
            "method",
            "method",
            "select",
            json!({ "options": METHODS, "value": merge_method::start(Model::of(view), r) }),
        ),
        field_spec(
            "force",
            "merge despite failing checks",
            "check",
            json!({ "value": false }),
        ),
    ];
    let form = ui::form("merge", fields, "Merge", "merge", None);
    Some(block(Some(&merge_title(r)), form, Some("warning")))
}

pub(super) fn merge(view: &ViewContext) -> Value {
    match target(view) {
        Err(why) => notify(why),
        Ok(r) if !empty(&r["no_merge"]) => notify(s(&r["no_merge"])),
        Ok(r) => {
            let method = merge_method::start(Model::of(view), r);
            ui::open(view, "merge", json!({ "method": method, "force": false }))
        }
    }
}

// ---------------------------------------------------------------- page

/// The highlighted pull request on the Pull requests page.
pub(super) fn on_prs(r: &Value) -> Value {
    let query = format!("repo:{} number:{}", s(&r["repo"]), s(&r["number"]));
    ui::open_tab_at("page:github:prs", &query)
}

/// What the highlighted pull request can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = Vec::new();
    if target(view).is_ok_and(|r| empty(&r["no_merge"])) {
        let label = if empty(&r["below"]) {
            "Merge…"
        } else {
            "Merge with those below…"
        };
        items.push(ui::merge(
            button(label, merge(view)),
            json!({ "variant": "primary" }),
        ));
    }
    items.push(button("Go to pull request", on_prs(r)));
    items.push(button("Copy URL", ui::copy(&s(&r["url"]))));
    items.push(link("Open on GitHub", s(&r["url"])));
    ui::toolbar(items)
}

/// What could not be read, one line each.
pub(super) fn problems(model: Model<'_>) -> Vec<Value> {
    let all: Vec<String> = model.extras()["problems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(s)
        .collect();
    let mut lines: Vec<Value> = all
        .iter()
        .take(PROBLEMS)
        .map(|p| text(format!("not read: {p}"), Some("warning")))
        .collect();
    if all.len() > PROBLEMS {
        lines.push(text(
            format!("and {} more not read", all.len() - PROBLEMS),
            Some("warning"),
        ));
    }
    lines
}

/// What the page says without a stack, given how many projects were not read.
pub(super) fn no_stacks(model: Model<'_>, unread: usize) -> String {
    let none = if unread == 0 {
        "no stacks: open a pull request onto another one's branch to start one"
    } else {
        "no stacks in the projects that could be read"
    };
    ui::empty_text(model, none)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let mut lines = problems(model);
    let table = ui::table(
        &no_stacks(model, lines.len()),
        TableOpts {
            align: Some("left"),
            columns: ui::beside_detail(view, detail_open(view), &["chain"]),
            // `needs` says what the tags would.
            show_tags: Some(false),
            ..TableOpts::default()
        },
    );
    let main = if lines.is_empty() {
        table
    } else {
        let mut sizes = vec![len(1); lines.len()];
        lines.push(table);
        sizes.push(fill(1));
        col(lines, sizes)
    };
    ui::prune(ui::page(Page {
        header: Some(ui::counts(model, &RULES)),
        main: block(Some(&ui::title(model, model.query())), main, None),
        detail: detail_open(view).then(|| detail(view)),
        actions: gui.then(|| actions(view)).flatten(),
        wizard: wizard(view),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    }))
}

pub(crate) fn command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let on_pr = |f: &dyn Fn(&Value) -> Value| on_row(view, "pull request", f);
    Ok(ui::prune(match name {
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "close" => ui::dismiss(view, detail_open(view)),
        "open" => on_pr(&|r| ui::open_url(&s(&r["url"]))),
        "copy_url" => on_pr(&|r| ui::copy(&s(&r["url"]))),
        "go_to_pr" => on_pr(&on_prs),
        "merge" => merge(view),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
