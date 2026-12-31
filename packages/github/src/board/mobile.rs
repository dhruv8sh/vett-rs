//! The board on a phone: a tab for each column. Its cards are a list the phone draws, as on
//! the other pages: a component would ask the computer for every point it is scrolled.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    Model, Phone, TabPage, ViewState, button, cards, menu, menu_item, merge, paged, s, text,
};

use super::shown::{self, Shown};
use super::view;
use crate::issues::mobile::page;

/// Where the view's state keeps the column shown, the first being 1.
const COLUMN: &str = "column";

/// The column shown: the one chosen, else that of the highlighted card, else the first.
fn at(view: &ViewContext, b: &Shown<'_>) -> usize {
    let chosen = ViewState::of(view).int(COLUMN);
    let chosen = chosen.and_then(|n| usize::try_from(n).ok()?.checked_sub(1));
    chosen
        .or_else(|| b.at.map(|(c, _)| c))
        .unwrap_or(0)
        .min(b.columns.len() - 1)
}

/// Shows the column to the right or the left.
pub(super) fn beside(view: &ViewContext, right: bool) -> Value {
    let Some(b) = Shown::of(view) else {
        return json!({});
    };
    let at = at(view, &b);
    let to = if right {
        Some(at + 1)
    } else {
        at.checked_sub(1)
    };
    match to.filter(|to| *to < b.columns.len()) {
        Some(to) => ViewState::of(view).set(json!({ COLUMN: to + 1 })),
        None => json!({}),
    }
}

/// A tap on the card of item `id`: opens it at once; its text follows.
fn tapped(view: &ViewContext, id: &str) -> Value {
    let state = ViewState::of(view);
    json!({
        "highlight": id,
        "state": state.with(json!({ "detail": true, "of": id }), &["mode"]),
        "action": crate::issue_text::ACTION,
        "rows": [id],
    })
}

/// `inspect`, where the list has the cards.
pub(super) fn inspect(view: &ViewContext) -> Value {
    match Model::of(view).focused_id() {
        Some(id) => tapped(view, id),
        None => vett_ui::notify("no item selected"),
    }
}

/// The board and view, and whether it is one list.
fn tools(view: &ViewContext) -> Option<Value> {
    let mut items = Vec::new();
    if view::stuck(view) {
        items.push(button("Dismiss", view::close(view)));
    }
    let table = view::as_table(view);
    let other = if table { "Columns" } else { "List" };
    items.push(button("Choose view…", view::choose(view)));
    items.push(button(other, view::other_layout(view)));
    vett_ui::toolbar(items)
}

/// What the item can do: the status after its own first.
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = Vec::new();
    let beside = [("Move to", true), ("Move back to", false)];
    let beside = beside.map(|(says, on)| Some((says, view::neighbour(view, r, on)?)));
    for (says, status) in beside.iter().flatten() {
        let to = view::move_to(view, r, status);
        items.push(button(&format!("{says} {status}"), to));
    }
    let other: Vec<Value> = shown::board(view)
        .map(shown::statuses)
        .unwrap_or_default()
        .iter()
        .filter(|to| **to != s(&r["status"]) && !beside.iter().flatten().any(|b| b.1 == **to))
        .map(|to| menu_item(to, view::move_to(view, r, to)))
        .collect();
    if !other.is_empty() {
        items.push(menu("Move elsewhere", other));
    }
    if !crate::issue_text::shown(view, true) {
        let load = json!({ "action": crate::issue_text::ACTION, "rows": [r["id"]] });
        items.push(button("Show description", load));
    }
    items.extend(crate::tasks::go(r));
    let url = s(&r["url"]);
    items.push(button("Open on GitHub", vett_ui::open_url(&url)));
    items.push(button("Copy URL", vett_ui::copy(&url)));
    vett_ui::toolbar(items)
}

/// A tab for each column, with its cards.
fn columns(view: &ViewContext, b: &Shown<'_>) -> Value {
    let tab = |c: &shown::Column<'_>| {
        TabPage::new(format!("{} ({})", c.title(), c.cards.len()), Value::Null)
    };
    let shown = i64::try_from(at(view, b) + 1).unwrap_or(1);
    paged(b.columns.iter().map(tab).collect(), shown, COLUMN, |i| {
        let column = &b.columns[i];
        let ids: Vec<&str> = column.cards.iter().map(|c| c.id).collect();
        merge(
            cards(
                &format!("nothing in {}", column.title()),
                "title",
                &[&["ref", "priority", "who"], &["project", "labels"]],
            ),
            json!({ "only": ids }),
        )
    })
}

/// The cards GitHub has not moved yet.
fn on_the_way(b: &Shown<'_>) -> Option<Value> {
    let moving = |c: &shown::Column<'_>| {
        let to = c.title().to_owned();
        let cards = c.cards.iter().filter(|c| c.moving);
        cards
            .map(|c| format!("moving {} to {to}…", s(&c.row["ref"])))
            .collect::<Vec<_>>()
    };
    let all: Vec<String> = b.columns.iter().flat_map(moving).collect();
    (!all.is_empty()).then(|| text(all.join(" · "), Some("info")))
}

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let shown = Shown::of(view).filter(|_| !view::as_table(view) && !model.rows().is_empty());
    let mut header = view::header(view);
    if header["text"] == "" {
        header = text(view::board_name(view), Some("muted"));
        if let Some(moving) = shown.as_ref().and_then(on_the_way) {
            header = moving;
        }
    }
    let main = if let Some(b) = &shown {
        columns(view, b)
    } else {
        cards(
            &vett_ui::empty_text(model, &view::nothing_there(view)),
            "title",
            &[
                &["ref", "status", "priority"],
                &["who", "project", "labels"],
            ],
        )
    };
    page(
        view,
        Phone {
            header: Some(header),
            toolbar: tools(view),
            main,
            detail: Some(view::detail(view)),
            actions: actions(view),
            wizard: view::wizard(view),
        },
    )
}
