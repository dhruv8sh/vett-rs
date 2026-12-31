//! The page's keys, the same on the terminal and the desktop.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};
use vett_ui::{
    Model, ViewState, command, copy, detail_open, dismiss, merge, notify, on_phone, on_row,
    open_tab_at, open_url, s,
};

use super::TAB;
use super::actions::{discard_form, has_notes, notes_form, release_form, target};
use super::rows::count;
use crate::issues::mobile::opened;

pub(crate) fn declared() -> Vec<Command> {
    let c = |name, key, short, help, on_item| command(TAB, name, key, short, help, on_item);
    vec![
        c(
            "inspect",
            "enter",
            "inspect",
            "show or hide what is still open in the milestone",
            true,
        ),
        c(
            "esc",
            "esc",
            "close",
            "close the open form (its text is kept) or the detail pane",
            false,
        ),
        c(
            "notes",
            "n",
            "draft notes",
            "have an agent draft the release notes (costs money)",
            true,
        ),
        c(
            "release",
            "e",
            "edit release",
            "edit the title and notes, and create the draft release on GitHub",
            true,
        ),
        c(
            "discard",
            "x",
            "discard notes",
            "discard the notes kept here (asks first)",
            true,
        ),
        c(
            "items",
            "i",
            "items",
            "list the milestone's items on the Items page",
            true,
        ),
        c(
            "open",
            "o",
            "open",
            "open the milestone in the browser",
            true,
        ),
        c(
            "copy_url",
            "y",
            "copy URL",
            "copy the milestone's URL",
            true,
        ),
    ]
}

/// What opens the notes there are: a key, or a phone's button.
pub(crate) fn edit_button(view: &ViewContext) -> &'static str {
    if on_phone(view) { "Edit release" } else { "e" }
}

/// Opens the form that asks for notes.
pub(crate) fn ask_notes(view: &ViewContext, r: &Value) -> Value {
    let (id, name) = (s(&r["id"]), s(&r["title"]));
    if has_notes(view, &id) {
        return notify(format!("{name} has notes: e edits them, x discards them"));
    }
    if count(&r["closed"]) == 0 {
        return notify(format!(
            "nothing is closed in {name}: no notes to write yet"
        ));
    }
    ViewState::of(view).set(json!({ "mode": notes_form(&id), "error": null }))
}

/// Opens the release's form on the notes there are, or on none to write them by hand.
pub(crate) fn edit(view: &ViewContext, r: &Value) -> Value {
    let id = s(&r["id"]);
    let state = ViewState::of(view);
    let mut drafts = state.get("drafts").as_object().cloned().unwrap_or_default();
    drafts
        .entry(id.clone())
        .or_insert_with(|| json!({ "title": s(&r["title"]), "body": "", "for": target(r) }));
    state.set(json!({ "mode": release_form(&id), "drafts": drafts, "error": null }))
}

pub(crate) fn ask_discard(view: &ViewContext, r: &Value) -> Value {
    let id = s(&r["id"]);
    if !has_notes(view, &id) {
        return notify(format!("{} has no notes to discard", s(&r["title"])));
    }
    ViewState::of(view).set(json!({ "mode": discard_form(&id), "error": null }))
}

pub(crate) fn show_items(r: &Value) -> Value {
    let name = s(&r["title"]);
    if s(&r["state"]) != "open" {
        return notify(format!(
            "{name} is closed: the Items page has only open milestones"
        ));
    }
    let query = format!(
        "repo:{} milestone:\"{}\"",
        s(&r["repo"]),
        name.replace('"', "")
    );
    open_tab_at("page:github:items", &query)
}

pub(crate) fn run(view: &ViewContext, name: &str) -> Option<Value> {
    let row = |f: &dyn Fn(&Value) -> Value| on_row(view, "milestone", f);
    Some(match name {
        "inspect" if on_phone(view) => opened(view, json!({})),
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "esc" => esc(view),
        "notes" => row(&|r| ask_notes(view, r)),
        "release" => row(&|r| edit(view, r)),
        "discard" => row(&|r| ask_discard(view, r)),
        "items" => row(&show_items),
        "open" => row(&|r| open_url(&s(&r["url"]))),
        "copy_url" => row(&|r| copy(&s(&r["url"]))),
        _ => return None,
    })
}

/// Closes the form, and only the form, or else the detail pane. Text in it is kept.
fn esc(view: &ViewContext) -> Value {
    let state = ViewState::of(view);
    let Some(mode) = state.mode() else {
        return dismiss(view, detail_open(view));
    };
    let closed = json!({ "state": state.with(json!({}), &["mode", "error"]) });
    let kept = mode
        .strip_prefix("release:")
        .filter(|id| has_notes(view, id))
        .map(|id| s(&state.get("drafts")[id]["for"]["milestone"]));
    match kept {
        Some(name) => merge(
            closed,
            notify(format!(
                "the notes of {name} are kept until vett closes: {} opens them",
                edit_button(view)
            )),
        ),
        None => closed,
    }
}

/// The row a form named `KIND:ID` is about.
pub(crate) fn row_of<'a>(view: &'a ViewContext, id: &str) -> Option<&'a Value> {
    Model::of(view).row(id)
}
