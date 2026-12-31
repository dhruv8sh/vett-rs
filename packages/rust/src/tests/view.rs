//! The terminal and desktop views and their keys.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{self as ui, Model};

use super::TAB;
use super::model::SLOWEST;
use crate::builds::view::{clock, duration};

const RULES: [(&str, &str, &str); 3] = [
    ("unreadable", "Unreadable", "danger"),
    ("failed", "Failed", "danger"),
    ("flaky", "Flaky", "warning"),
];

const FAILED: &str = "is:failed";
const SLOW: &str = "sort:took-desc";

/// Every profile inherits the path of `default`.
const SETUP: &str = "This page shows the failed, flaky and slowest tests from the JUnit report \
that cargo-nextest writes. The report is off until a project turns it on:

1. Add these lines to .config/nextest.toml in the project's workspace root:

     [profile.default.junit]
     path = \"junit.xml\"

2. Run the tests:

     cargo nextest run --no-fail-fast

The page looks again every two minutes and after each vett build.

Not shown: runs of plain cargo test, and runs in worktrees outside the project's directory.";

pub(super) fn commands() -> Vec<Command> {
    [
        (
            "inspect",
            "enter",
            "inspect",
            "show or hide the test's failure and output",
            true,
        ),
        ("close", "esc", "close", "close the detail pane", false),
        (
            "failing",
            "f",
            "failing",
            "show only the failed tests, or all again",
            false,
        ),
        (
            "slowest",
            "s",
            "slowest",
            "show the slowest tests first, or the failed ones again",
            false,
        ),
        (
            "rerun",
            "R",
            "rerun",
            "run this test again in the build queue (asks first)",
            true,
        ),
        ("copy", "y", "copy", "copy the test's name", true),
    ]
    .into_iter()
    .map(|(name, key, short, help, on_item)| ui::command(TAB, name, key, short, help, on_item))
    .collect()
}

fn has(query: &str, word: &str) -> bool {
    query.split(' ').any(|w| w == word)
}

/// `query` without `word`, or with it at the end; the rest stays as it was typed. A new
/// order takes the place of the old one.
fn toggled(query: &str, word: &str) -> String {
    let on = has(query, word);
    let sort = word.starts_with("sort:");
    let mut words: Vec<&str> = query
        .split(' ')
        .filter(|w| *w != word && !(sort && w.starts_with("sort:")))
        .collect();
    if !on {
        words.push(word);
    }
    words.join(" ").trim().to_owned()
}

fn toggle(view: &ViewContext, word: &str) -> Value {
    json!({ "query": toggled(Model::of(view).query(), word) })
}

pub(super) fn tone(outcome: &str) -> Option<&'static str> {
    match outcome {
        "failed" | "unreadable" => Some("danger"),
        "flaky" => Some("warning"),
        "passed" => Some("success"),
        _ => None,
    }
}

/// `failed (test timeout) · 1.2s · 2 retries`.
pub(super) fn headline(r: &Value) -> String {
    let s = |k: &str| ui::s(&r[k]);
    let mut parts = vec![if ui::empty(&r["kind"]) {
        s("outcome")
    } else {
        format!("{} ({})", s("outcome"), s("kind"))
    }];
    parts.push(duration(ui::num(&r["took"])));
    match s("retries").as_str() {
        "" | "0" => {}
        "1" => parts.push("1 retry".to_owned()),
        n => parts.push(format!("{n} retries")),
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

/// The failure and the end of the output, as one text that scrolls.
pub(super) fn failure(r: &Value) -> String {
    let outcome = ui::s(&r["outcome"]);
    let (message, output) = (ui::s(&r["message"]), ui::s(&r["output"]));
    let mut parts = Vec::new();
    if outcome == "flaky" {
        parts.push("The first failed attempt:".to_owned());
    }
    parts.push(message);
    match outcome.as_str() {
        "failed" | "flaky" if output.is_empty() => {
            parts.push("The report holds no output for this test.".to_owned());
        }
        "failed" | "flaky" => parts.push(format!("End of the output\n{output}")),
        "passed" => parts.push("The test passed.".to_owned()),
        _ => {}
    }
    parts.retain(|p| !p.is_empty());
    parts.join("\n\n")
}

/// Where the test and its result come from.
pub(super) fn origin(r: &Value) -> String {
    let s = |k: &str| ui::s(&r[k]);
    let mut origin = Vec::new();
    if !ui::empty(&r["binary"]) {
        origin.push(format!("{} in {}", s("binary"), s("project")));
        origin.push(format!("profile {}", s("profile")));
    }
    if ui::empty(&r["written"]) {
        origin.push(ui::tilde(&s("report")));
    } else {
        origin.push(format!("report of {}", clock(&s("written"))));
    }
    origin.join(" · ")
}

fn detail(r: Option<&Value>, surface: Surface) -> Value {
    let Some(r) = r else {
        return ui::block(Some("Test"), ui::nothing("no test selected"), None);
    };
    let mut children = vec![
        ui::text(headline(r), tone(&ui::s(&r["outcome"]))),
        ui::text(origin(r), Some("muted")),
        ui::scroll(ui::text(failure(r), None), None, None),
    ];
    let mut sizes = vec![ui::len(1), ui::len(2), ui::fill(1)];
    if surface == Surface::Tui {
        let hint = if can_run(r) {
            "R run again · y copy name"
        } else {
            "y copy name"
        };
        children.push(ui::text(hint, Some("muted")));
        sizes.push(ui::len(1));
    }
    ui::block(Some(&ui::s(&r["test"])), ui::col(children, sizes), None)
}

fn can_run(r: &Value) -> bool {
    ui::truthy(&r["runnable"])
}

fn rerun(r: &Value) -> Value {
    json!({ "action": "rerun", "rows": [r["id"]] })
}

/// What the highlighted test can do (desktop and phone buttons).
pub(super) fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = Vec::new();
    if can_run(r) {
        items.push(ui::merge(
            ui::button("Run again…", rerun(r)),
            json!({ "variant": "primary" }),
        ));
    }
    items.push(ui::button("Copy name", ui::copy(&ui::s(&r["test"]))));
    ui::toolbar(items)
}

/// The page's own actions (desktop and phone buttons).
pub(super) fn toolbar(view: &ViewContext) -> Option<Value> {
    let query = Model::of(view).query();
    let order = if has(query, SLOW) {
        "Failed first"
    } else {
        "Slowest first"
    };
    ui::toolbar(vec![
        vett_ui::filter("Failing", has(query, FAILED), toggle(view, FAILED)),
        ui::button(order, toggle(view, SLOW)),
    ])
}

/// `Report off: a, b`, with the names in `extras[key]`.
fn named(model: Model<'_>, key: &str, label: &str) -> Option<String> {
    let names = ui::s(&model.extras()[key]);
    (!names.is_empty()).then(|| format!("{label}: {names}"))
}

/// The projects that have nothing on this page.
fn missing(model: Model<'_>) -> Vec<String> {
    [
        named(model, "waiting", "No report yet"),
        named(model, "off", "Report off"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The columns there is room for: names are long, and the detail pane shows the rest.
fn columns(view: &ViewContext, open: bool) -> Option<Vec<String>> {
    let keys: &[&str] = match view.surface {
        Surface::Tui if view.size.width < 100.0 => &["outcome", "test", "crate", "took"],
        Surface::Tui if open && !is_narrow(view) => &["outcome", "test", "took"],
        _ => return None,
    };
    Some(keys.iter().map(|k| (*k).to_owned()).collect())
}

/// A terminal without room for a pane beside the table: output needs the width.
fn is_narrow(view: &ViewContext) -> bool {
    view.surface == Surface::Tui && view.size.width < 120.0
}

/// How to get results, instead of an empty table.
pub(super) fn setup(model: Model<'_>) -> Value {
    let mut text = missing(model);
    if model.extras()["projects"] == 0 {
        text.push(
            "No Rust project is registered: `vett project add <directory>` adds one.".to_owned(),
        );
    }
    let mut all = String::new();
    if !text.is_empty() {
        all = text.join("\n") + "\n\n";
    }
    all.push_str(SETUP);
    ui::scroll(ui::text(all, None), None, None)
}

/// Whether no project has a result, so that the page says how to get them.
pub(super) fn no_results(model: Model<'_>) -> bool {
    model.total() == 0 && !model.loading() && !model.failed()
}

pub(super) fn header(model: Model<'_>) -> Value {
    if no_results(model) {
        return ui::spans(vec![json!({ "text": "no test results", "dim": true })]);
    }
    let mut header = ui::counts(model, &RULES);
    if let Some(spans) = header["spans"].as_array_mut() {
        for note in missing(model) {
            spans.push(json!({ "text": format!("  {note}"), "dim": true }));
        }
    }
    header
}

pub(super) fn render(view: &ViewContext) -> Value {
    if ui::on_phone(view) {
        return super::mobile::render(view);
    }
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let none = no_results(model);
    let narrow = is_narrow(view);
    let open = ui::detail_open(view) && !none;
    let body = if none {
        setup(model)
    } else {
        ui::table(
            &ui::empty_text(model, "no test results"),
            ui::TableOpts {
                align: Some("left"),
                columns: columns(view, open),
                // The outcome column says it.
                show_tags: Some(false),
                ..ui::TableOpts::default()
            },
        )
    };
    let extra = if model.query().is_empty() && !none {
        format!("with the {SLOWEST} slowest of each report")
    } else {
        model.query().to_owned()
    };
    ui::prune(ui::with_toolbar(
        (gui && !none).then(|| toolbar(view)).flatten(),
        ui::page(ui::Page {
            item_hints: (!gui).then(|| model.focused().is_some()),
            header: Some(header(model)),
            main: ui::block(Some(&ui::title(model, &extra)), body, None),
            actions: gui.then(|| actions(view)).flatten(),
            detail: open.then(|| detail(model.focused(), view.surface)),
            dir: narrow.then_some("v"),
            ratio: Some(if narrow { 0.4 } else { 0.5 }),
            ..ui::Page::default()
        }),
    ))
}

pub(super) fn command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let out = match name {
        "inspect" => ui::ViewState::of(view).set(json!({ "detail": !ui::detail_open(view) })),
        "close" => ui::dismiss(view, ui::detail_open(view)),
        "failing" => toggle(view, FAILED),
        "slowest" => toggle(view, SLOW),
        "copy" => ui::on_row(view, "test", |r| ui::copy(&ui::s(&r["test"]))),
        "rerun" => ui::on_row(view, "test", |r| {
            if can_run(r) {
                rerun(r)
            } else {
                ui::notify(format!("{} cannot be run by its name", ui::s(&r["test"])))
            }
        }),
        _ => {
            return Err(Error::new("unknown_method", format!("no command `{name}`")));
        }
    };
    Ok(ui::prune(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_goes_in_and_out_of_the_query() {
        assert_eq!(toggled("", FAILED), "is:failed");
        assert_eq!(toggled("is:failed", FAILED), "");
        assert_eq!(
            toggled("\"two  words\" is:failed", FAILED),
            "\"two  words\""
        );
        assert_eq!(
            toggled("is:failed sort:project-asc", SLOW),
            "is:failed sort:took-desc"
        );
    }
}
