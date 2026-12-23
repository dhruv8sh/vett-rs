//! The board on the page: one at a time, that of the highlighted item.

use serde_json::Value;
use vett_sdk::protocol::ViewContext;
use vett_ui::{Model, ViewState, s};

/// The column of the items without a status.
pub(super) const NO_STATUS: &str = "No status";

pub(super) struct Card<'a> {
    pub id: &'a str,
    pub row: &'a Value,
    /// It is on its way here: GitHub has not answered yet.
    pub moving: bool,
}

pub(super) struct Column<'a> {
    /// `None`: the items without one.
    pub status: Option<String>,
    pub tone: String,
    pub cards: Vec<Card<'a>>,
}

impl Column<'_> {
    pub(super) fn title(&self) -> &str {
        self.status.as_deref().unwrap_or(NO_STATUS)
    }
}

pub(super) struct Shown<'a> {
    pub columns: Vec<Column<'a>>,
    /// The highlighted card: its column, and its place there.
    pub at: Option<(usize, usize)>,
}

/// A view that can be chosen.
pub(super) struct Choice {
    pub label: String,
    pub board: String,
    pub key: String,
    pub view: u64,
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn boards(about: &Value) -> &[Value] {
    array(&about["boards"])
}

/// Every view of every board; the board is named when there are several.
pub(super) fn choices(about: &Value) -> Vec<Choice> {
    let boards = boards(about);
    let of = |b: &Value| {
        let board = s(&b["label"]);
        let choice = |v: &Value| {
            let view = s(&v["label"]);
            Some(Choice {
                label: match boards.len() {
                    1 => view,
                    _ => format!("{board} · {view}"),
                },
                board: board.clone(),
                key: s(&b["key"]),
                view: v["number"].as_u64()?,
            })
        };
        array(&b["views"])
            .iter()
            .filter_map(choice)
            .collect::<Vec<_>>()
    };
    boards.iter().flat_map(of).collect()
}

/// The board shown: the highlighted item's, else the one chosen last, else the first.
pub(super) fn board(view: &ViewContext) -> Option<&Value> {
    let model = Model::of(view);
    let boards = boards(model.extras());
    let state = ViewState::of(view);
    let named = |label: String| boards.iter().find(|b| s(&b["label"]) == label);
    model
        .focused()
        .and_then(|r| named(s(&r["board"])))
        .or_else(|| named(state.str("board")?.to_owned()))
        .or(boards.first())
}

pub(super) fn statuses(board: &Value) -> Vec<String> {
    array(&board["statuses"]).iter().map(s).collect()
}

/// The chosen view of `board`.
pub(super) fn view_of(board: &Value) -> Option<String> {
    array(&board["views"])
        .iter()
        .find(|v| v["number"] == board["view"])
        .map(|v| s(&v["label"]))
}

/// Where `row` is being moved to.
pub(super) fn moving(state: &ViewState, row: &Value) -> Option<String> {
    let to = state.get("moving")[row["id"].as_str()?].as_str()?;
    (to != s(&row["status"])).then(|| to.to_owned())
}

impl<'a> Shown<'a> {
    /// `None` without a board that has columns.
    pub(super) fn of(view: &'a ViewContext) -> Option<Self> {
        let (model, state) = (Model::of(view), ViewState::of(view));
        let board = board(view)?;
        let label = s(&board["label"]);
        let none = Column {
            status: None,
            tone: "muted".into(),
            cards: Vec::new(),
        };
        let known = statuses(board).into_iter().map(|status| Column {
            tone: board["tones"][&status].as_str().unwrap_or("muted").into(),
            status: Some(status),
            cards: Vec::new(),
        });
        let mut columns: Vec<Column<'a>> = std::iter::once(none).chain(known).collect();
        for row in model.rows().iter().filter(|r| s(&r["board"]) == label) {
            let to = moving(&state, row);
            let moving = to.is_some();
            let status = to.unwrap_or_else(|| s(&row["status"]));
            // The first has none.
            let at = columns
                .iter()
                .position(|c| c.status.as_ref() == Some(&status));
            columns[at.unwrap_or(0)].cards.push(Card {
                id: row["id"].as_str().unwrap_or_default(),
                row,
                moving,
            });
        }
        // Nothing can be moved there, so it shows only while something is there.
        if columns[0].cards.is_empty() {
            columns.remove(0);
        }
        let focused = model.focused_id();
        let at = columns.iter().enumerate().find_map(|(c, column)| {
            let i = column.cards.iter().position(|x| Some(x.id) == focused)?;
            Some((c, i))
        });
        (!columns.is_empty()).then_some(Self { columns, at })
    }

    /// The card at the height of the highlighted one in the next column that has any, to the
    /// right or the left.
    pub(super) fn beside(&self, right: bool) -> Option<&str> {
        let (c, i) = self.at?;
        let filled = |c: &&Column<'_>| !c.cards.is_empty();
        let column = if right {
            self.columns[c + 1..].iter().find(filled)
        } else {
            self.columns[..c].iter().rev().find(filled)
        }?;
        Some(column.cards[i.min(column.cards.len() - 1)].id)
    }
}
