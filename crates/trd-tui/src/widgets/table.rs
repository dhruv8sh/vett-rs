//! A bordered table with a highlighted cursor row and optional checkboxes.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::Line;
use ratatui::widgets::{Block, Cell, HighlightSpacing, Paragraph, Row, Table, TableState};

use super::selection::ListSelection;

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

    pub fn render(self, frame: &mut Frame, area: Rect) {
        let mut block = Block::bordered().title(self.title);
        if self.focused {
            block = block.border_style(Style::new().cyan());
        }
        if self.rows.is_empty() {
            frame.render_widget(Paragraph::new(self.empty.dim()).block(block), area);
            return;
        }
        let checks = self.checks;
        let mut widths = self.widths;
        let mut header: Vec<Cell> = self.header.into_iter().map(Cell::from).collect();
        if checks.is_some() {
            widths.insert(0, Constraint::Length(3));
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
            .block(block)
            .row_highlight_style(highlight)
            .highlight_symbol("› ")
            .highlight_spacing(HighlightSpacing::Always);
        let mut state = TableState::default().with_selected(self.cursor);
        frame.render_stateful_widget(table, area, &mut state);
    }
}
