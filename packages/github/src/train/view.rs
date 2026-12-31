//! The terminal's and the desktop's views and keys: what is next in each train,
//! the order, and a detail pane.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, TableOpts, ViewState, block, button, command as cmd, detail_open, empty,
    fill, len, link, nothing, notify, num, on_row, pair, s, text, truthy,
};

use super::TAB;

pub(super) const RULES: [(&str, &str, &str); 5] = [
    ("ready", "Ready to merge", "success"),
    ("misplaced", "Wrong order", "warning"),
    ("ci_failing", "CI failing", "danger"),
    ("conflict", "Conflict", "danger"),
    ("unloaded", "Not loaded", "muted"),
];

/// Lines about what is next, one a repository, before the rest is only counted.
const NEXT_LINES: usize = 3;

/// Command, key, short name, help, whether it needs a row.
const KEYS: [(&str, &str, &str, &str, bool); 8] = [
    (
        "inspect",
        "enter",
        "inspect",
        "show or hide what the PR waits for",
        true,
    ),
    ("close", "esc", "close", "close the detail pane", false),
    (
        "merge",
        "M",
        "merge next",
        "merge the first PR of the highlighted repository's train (asks first)",
        true,
    ),
    ("up", "K", "move up", "merge the PR earlier", true),
    ("down", "J", "move down", "merge the PR later", true),
    (
        "remove",
        "x",
        "remove",
        "take the selected PRs out of the train (they stay open)",
        true,
    ),
    ("open", "o", "open", "open the PR in the browser", true),
    (
        "copy_url",
        "y",
        "copy url",
        "copy the PR's URL to the clipboard",
        true,
    ),
];

pub(crate) fn commands() -> Vec<Command> {
    KEYS.into_iter()
        .map(|(name, key, short, help, on_item)| {
            let mut command = cmd(TAB, name, key, short, help, on_item);
            if name == "inspect" {
                command.keys.push("v".into());
            }
            command
        })
        .collect()
}

/// The first of each train.
fn nexts(model: Model<'_>) -> impl Iterator<Item = &Value> {
    model.extras()["next"].as_array().into_iter().flatten()
}

/// The first of the train the row is in.
fn next_of<'a>(model: Model<'a>, row: &Value) -> Option<&'a Value> {
    let repo = s(&row["repo"]);
    nexts(model).find(|n| n["repo"] == repo.as_str())
}

/// What is next in each train that shows, the ready ones first.
pub(super) fn next_lines(view: &ViewContext) -> Vec<Value> {
    let model = Model::of(view);
    let mut lines = Vec::new();
    if truthy(&model.extras()["damaged"]) {
        lines.push(text(
            "Some of the saved order could not be read; the next change keeps the old file as train.json.bad",
            Some("warning"),
        ));
    }
    let mut shown: Vec<&Value> = nexts(model)
        .filter(|n| {
            model
                .rows()
                .iter()
                .any(|r| n["repo"] == s(&r["repo"]).as_str())
        })
        .collect();
    shown.sort_by_key(|n| n["ready"] != true);
    let more = shown.len().saturating_sub(NEXT_LINES);
    for n in shown.iter().take(NEXT_LINES) {
        let id = s(&n["id"]);
        lines.push(if n["ready"] == true {
            let ready = if view.surface == Surface::Tui {
                "is ready: M merges it"
            } else {
                "is ready to merge"
            };
            text(
                format!("✔ {id} {ready} into {}", s(&n["base"])),
                Some("success"),
            )
        } else {
            text(format!("● {id} is next: {}", s(&n["why"])), Some("warning"))
        });
    }
    if more > 0 {
        lines.push(text(format!("and {more} more trains"), Some("muted")));
    }
    lines
}

/// What there is to say about `r`.
pub(super) fn facts(r: &Value) -> Value {
    let known = !truthy(&r["unloaded"]);
    let ready = truthy(&r["ready"]);
    let or = |key: &str, none: &str| match s(&r[key]) {
        v if v.is_empty() => none.to_owned(),
        v => v,
    };
    let mut pairs = vec![
        pair("title", s(&r["title"]), None),
        pair(
            "place",
            format!("{} of {}", s(&r["position"]), s(&r["length"])),
            None,
        ),
        pair(
            "waits for",
            if ready {
                "nothing, as far as GitHub's list says".to_owned()
            } else {
                s(&r["why"])
            },
            Some(if ready { "success" } else { "warning" }),
        ),
    ];
    if known {
        let ci = s(&r["ci"]);
        let checks = if ci == "none" {
            "none".to_owned()
        } else {
            format!(
                "{ci} ({} total, {} running)",
                or("ci_total", "0"),
                or("ci_pending", "0")
            )
        };
        pairs.extend([
            pair(
                "branch",
                format!("{} → {}", s(&r["branch"]), s(&r["base"])),
                None,
            ),
            pair("merge", or("mergeable", "unknown"), None),
            pair("checks", checks, None),
            pair("failing", s(&r["failed"]), Some("danger")),
            pair("review", or("review", "none").replace('_', " "), None),
            pair("author", s(&r["author"]), None),
        ]);
    }
    pairs.push(pair("url", s(&r["url"]), None));
    ui::kv(pairs)
}

fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(
            Some("Pull request"),
            nothing("no pull request selected"),
            None,
        );
    };
    let body = facts(r);
    let body = if view.surface == Surface::Gui {
        body
    } else {
        let help = "M merge next · K J move · x remove · o open · y copy url";
        ui::col(vec![body, text(help, Some("muted"))], vec![fill(1), len(1)])
    };
    block(Some(&format!("PR {}", s(&r["id"]))), body, None)
}

/// What `r`, the highlighted pull request, can do.
pub(super) fn actions(view: &ViewContext, r: &Value) -> Vec<Value> {
    let model = Model::of(view);
    let run =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = Vec::new();
    if let Some(n) = next_of(model, r).filter(|n| n["ready"] == true) {
        items.push(ui::merge(
            button(&format!("Merge #{}…", s(&n["number"])), merge_next(view)),
            json!({ "variant": "primary" }),
        ));
    }
    if !truthy(&r["next"]) {
        items.push(run("Move up", "up"));
    }
    if num(&r["position"]) < num(&r["length"]) {
        items.push(run("Move down", "down"));
    }
    items.push(run("Remove from the train", "remove"));
    if !empty(&r["failed_url"]) {
        items.push(link("Failing check", s(&r["failed_url"])));
    }
    if !empty(&r["url"]) {
        items.push(link("Open on GitHub", s(&r["url"])));
    }
    items
}

/// Where pull requests are added from.
pub(super) fn adder() -> Value {
    button("Add pull requests…", ui::open_tab("page:github:prs"))
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let table = ui::table(
        &ui::empty_text(
            model,
            "the merge train is empty: T on the Pull requests page adds to it",
        ),
        TableOpts {
            align: Some("left"),
            columns: ui::beside_detail(view, detail_open(view), &["place", "id"]),
            ..TableOpts::default()
        },
    );
    let mut lines = next_lines(view);
    let mut sizes = vec![len(1); lines.len()];
    lines.push(table);
    sizes.push(fill(1));
    let page = ui::page(ui::Page {
        header: Some(ui::counts(model, &RULES)),
        main: block(
            Some(&ui::title(model, model.query())),
            ui::col(lines, sizes),
            None,
        ),
        detail: detail_open(view).then(|| detail(view)),
        actions: model
            .focused()
            .filter(|_| gui)
            .and_then(|r| ui::toolbar(actions(view, r))),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..ui::Page::default()
    });
    let top = gui.then(|| ui::toolbar(vec![adder()])).flatten();
    ui::prune(ui::with_toolbar(top, page))
}

/// Asks for the merge of the first in the highlighted row's train, if it is ready. vett
/// shows what will happen and waits for the person's yes.
fn merge_next(view: &ViewContext) -> Value {
    on_row(view, "pull request", |r| {
        match next_of(Model::of(view), r) {
            None => notify("the merge train is still loading"),
            Some(n) if n["ready"] != true => {
                notify(format!("{} is next, but {}", s(&n["id"]), s(&n["why"])))
            }
            Some(n) => json!({ "action": "merge", "rows": [n["id"]] }),
        }
    })
}

/// Moves the highlighted row, whatever is selected.
fn shift(view: &ViewContext, to: &str) -> Value {
    on_row(view, "pull request", |r| {
        let end = match to {
            "up" if truthy(&r["next"]) => "first",
            "down" if num(&r["position"]) == num(&r["length"]) => "last",
            _ => return json!({ "action": to, "rows": [r["id"]] }),
        };
        notify(format!("{} is already {end}", s(&r["id"])))
    })
}

pub(crate) fn command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let url = |f: fn(&str) -> Value| {
        on_row(view, "pull request", |r| match s(&r["url"]) {
            url if url.is_empty() => notify(format!("the URL of {} is not known", s(&r["id"]))),
            url => f(&url),
        })
    };
    Ok(ui::prune(match name {
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "close" => ui::dismiss(view, detail_open(view)),
        "merge" => merge_next(view),
        "up" | "down" => shift(view, name),
        "remove" => on_row(view, "pull request", |_| json!({ "action": "remove" })),
        "open" => url(ui::open_url),
        "copy_url" => url(ui::copy),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
