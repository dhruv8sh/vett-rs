//! A bordered table with a highlighted cursor row, optional checkboxes and the row under the
//! mouse pointer hovered.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Block, Cell, HighlightSpacing, Paragraph, Row, Table, TableState};

use super::hits::{HitMap, PaneId, RowHit, TableHit};
use super::selection::ListSelection;
use crate::theme;

/// Width of the cursor column (`HIGHLIGHT` with `HighlightSpacing::Always`).
const CURSOR_W: u16 = 2;
const HIGHLIGHT: &str = "› ";
/// Width of the checkbox column.
const CHECK_W: u16 = 3;

/// One row: a stable key (used for checkboxes) and its cells.
pub struct TableRow<'a> {
    pub key: String,
    pub cells: Vec<Cell<'a>>,
    /// Draws a checkbox (when the table has them); rows that cannot be selected have none.
    pub checkable: bool,
}

impl<'a> TableRow<'a> {
    pub fn new<C>(key: impl Into<String>, cells: impl IntoIterator<Item = C>) -> Self
    where
        C: Into<Cell<'a>>,
    {
        Self {
            key: key.into(),
            cells: cells.into_iter().map(Into::into).collect(),
            checkable: true,
        }
    }

    /// A row that cannot be checked: no checkbox is drawn for it.
    #[must_use]
    pub fn checkable(mut self, checkable: bool) -> Self {
        self.checkable = checkable;
        self
    }
}

/// Builder for a selectable table:
///
/// ```ignore
/// SelectableTable::new("Builds", &["id", "state"], vec![Constraint::Length(8), Constraint::Fill(1)], rows)
///     .cursor(sel.selected(len))
///     .checkboxes(&sel)
///     .focused(true)
///     .render(frame, area);
/// ```
pub struct SelectableTable<'a> {
    title: Line<'a>,
    header: Vec<&'a str>,
    widths: Vec<Constraint>,
    rows: Vec<TableRow<'a>>,
    cursor: Option<usize>,
    checks: Option<&'a ListSelection>,
    focused: bool,
    empty: &'a str,
    record: Option<(&'a HitMap, PaneId, usize)>,
}

impl<'a> SelectableTable<'a> {
    pub fn new(
        title: impl Into<Line<'a>>,
        header: &[&'a str],
        widths: Vec<Constraint>,
        rows: Vec<TableRow<'a>>,
    ) -> Self {
        Self {
            title: title.into(),
            header: header.to_vec(),
            widths,
            rows,
            cursor: None,
            checks: None,
            focused: true,
            empty: "nothing here",
            record: None,
        }
    }

    /// The highlighted row (none when the cursor is in another table).
    #[must_use]
    pub fn cursor(mut self, cursor: Option<usize>) -> Self {
        self.cursor = cursor;
        self
    }

    /// Prefix every row with `[x]`/`[ ]` from `selection`'s checked keys.
    #[must_use]
    pub fn checkboxes(mut self, selection: &'a ListSelection) -> Self {
        self.checks = Some(selection);
        self
    }

    /// Unfocused tables draw their cursor dimmed and their border plain.
    #[must_use]
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Text shown instead of an empty table (e.g. "loading…").
    #[must_use]
    pub fn empty(mut self, text: &'a str) -> Self {
        self.empty = text;
        self
    }

    /// Records the drawn rows in `hits` for mouse clicks, as `pane` rows `base + i` (a pane
    /// drawn as several tables numbers its rows on).
    #[must_use]
    pub fn record(mut self, hits: &'a HitMap, pane: PaneId, base: usize) -> Self {
        self.record = Some((hits, pane, base));
        self
    }

    pub fn render(self, frame: &mut Frame, area: Rect) {
        let record = self.record;
        let checkable = self.checks.is_some();
        let len = self.rows.len();
        let mut block = Block::bordered().title(self.title);
        if self.focused {
            block = block.border_style(Style::new().cyan());
        }
        let inner = block.inner(area);
        if self.rows.is_empty() {
            frame.render_widget(Paragraph::new(self.empty.dim()).block(block), area);
            if let Some((hits, pane, _)) = record {
                hits.table(TableHit {
                    pane,
                    area,
                    rows: Vec::new(),
                    checkbox: None,
                });
            }
            return;
        }
        let checks = self.checks;
        let mut widths = self.widths;
        let mut header: Vec<Cell> = self.header.into_iter().map(Cell::from).collect();
        if checks.is_some() {
            widths.insert(0, Constraint::Length(CHECK_W));
            header.insert(0, Cell::from(""));
        }
        let rows = self.rows.into_iter().map(|row| {
            let mut cells = row.cells;
            if let Some(sel) = checks {
                let mark = if !row.checkable {
                    ""
                } else if sel.is_checked(&row.key) {
                    "[x]"
                } else {
                    "[ ]"
                };
                cells.insert(0, Cell::from(mark));
            }
            Row::new(cells)
        });
        let highlight = if self.focused {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Style::new().add_modifier(Modifier::UNDERLINED)
        };
        let table = Table::new(rows, widths)
            .header(Row::new(header).bold())
            .row_highlight_style(highlight)
            .highlight_symbol(HIGHLIGHT)
            .highlight_spacing(HighlightSpacing::Always);
        let cursor = self.cursor;
        let mut state = TableState::default().with_selected(cursor);
        frame.render_stateful_widget(table, inner, &mut state);
        let visible = usize::from(inner.height.saturating_sub(1));
        let offset = state.offset();
        if len > visible && visible > 0 {
            let last = len.min(offset + visible);
            block = block.title_bottom(
                Line::from(format!(" {}-{last}/{len} j/k ", offset + 1))
                    .dim()
                    .right_aligned(),
            );
        }
        frame.render_widget(block, area);
        if let Some((hits, pane, base)) = record {
            // Body rows start under the one-line header, from the offset ratatui scrolled to.
            let body_y = inner.y.saturating_add(1);
            let rows = (offset..len.min(offset + visible))
                .map(|i| RowHit {
                    area: Rect::new(
                        inner.x,
                        body_y + u16::try_from(i - offset).unwrap_or(u16::MAX),
                        inner.width,
                        1,
                    ),
                    index: base + i,
                })
                .collect::<Vec<_>>();
            paint_hover(frame, hits, &rows, cursor.map(|c| base + c));
            let from = inner.x + CURSOR_W;
            hits.table(TableHit {
                pane,
                area,
                rows,
                checkbox: checkable.then_some((from, from + CHECK_W)),
            });
        }
    }
}

/// Paints the row under the pointer, unless it is the cursor row (`cursor`, as a pane index):
/// the selection shows instead.
fn paint_hover(frame: &mut Frame, hits: &HitMap, rows: &[RowHit], cursor: Option<usize>) {
    let Some(pointer) = hits.pointer() else {
        return;
    };
    if let Some(row) = rows.iter().find(|r| r.area.contains(pointer))
        && Some(row.index) != cursor
    {
        theme::paint_hover(frame.buffer_mut(), row.area);
    }
}
