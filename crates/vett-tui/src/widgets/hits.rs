//! The screen layout as last drawn, for mouse hit-testing.
//!
//! [`ui::draw`](crate::ui::draw) takes `&App` (drawing stays pure), so it records what it
//! renders into [`App::hits`](crate::app::App::hits), a [`HitMap`] with interior mutability
//! (like [`Scroll`](super::Scroll) learns its range while drawn). Each frame starts with
//! [`HitMap::reset`]; widgets record the exact rects they draw (tab titles, table body rows
//! after the table's own scroll offset, log panes, modal options and buttons).
//! [`update`](crate::app::update) maps a click with [`HitMap::at`]. A click therefore always
//! refers to the frame the user saw.
//!
//! The map also carries the mouse pointer into the frame ([`HitMap::pointer`]): the widget that
//! draws the row under it paints it with [`theme::HOVER`](crate::theme::HOVER), so the hover
//! always marks the row a click there would hit, whatever scrolled or reloaded meanwhile.

use std::cell::{Cell, RefCell};

use crossterm::event::KeyCode;
use ratatui::layout::{Position, Rect};

/// A list pane a table row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneId {
    /// Registered projects on the dashboard (checkboxes toggle session focus).
    Projects,
    /// Both PR tables (one cursor over mine, then requested).
    Prs,
    /// Queue and recent builds (one cursor).
    Builds,
    Tasks,
    /// The issue graph's rows.
    Graph,
    Worktrees,
    Milestones,
    MilestoneItems,
    /// A project view's items.
    ViewItems,
    Requests,
    Runs,
    /// The draft editor's comments.
    Comments,
    /// The settings tab's sections and settings.
    SettingsSections,
    SettingsRows,
}

/// A scrollable log pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogPane {
    Build,
    Review,
}

/// One drawn table body row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowHit {
    /// The row's screen line and columns.
    pub area: Rect,
    /// The row's index in its pane's selection (after the filter).
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableHit {
    pub pane: PaneId,
    /// The whole table, borders included.
    pub area: Rect,
    pub rows: Vec<RowHit>,
    /// Columns of the checkbox cell, if the table draws checkboxes.
    pub checkbox: Option<(u16, u16)>,
}

/// A modal's clickable parts. Clicks elsewhere on the screen are ignored while it is open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModalHit {
    pub area: Rect,
    /// Option rows (pickers), by option index.
    pub options: Vec<(Rect, usize)>,
    /// Key-hint buttons: clicking one presses its key.
    pub buttons: Vec<(Rect, KeyCode)>,
}

/// Everything clickable in the last frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Layout {
    /// Tab titles, by tab index.
    pub tabs: Vec<(Rect, usize)>,
    pub tables: Vec<TableHit>,
    pub logs: Vec<(Rect, LogPane)>,
    pub modal: Option<ModalHit>,
}

/// What is under a screen cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    /// A table row; `checkbox` when on its checkbox cell.
    Row {
        pane: PaneId,
        index: usize,
        checkbox: bool,
    },
    /// Inside a table, not on a row (borders, header, empty space).
    Pane(PaneId),
    Log(LogPane),
    /// An option of the open modal.
    Option(usize),
    /// A key-hint button of the open modal.
    Button(KeyCode),
    /// Inside the open modal, on nothing clickable.
    Modal,
}

/// What the mouse pointer is over, as far as the hover highlight goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hover {
    /// A table row (its checkbox included).
    Row { pane: PaneId, index: usize },
    /// An option of the open modal.
    Option(usize),
}

/// The [`Layout`] of the last frame, written while drawing, and the pointer drawn with it.
#[derive(Debug, Default)]
pub struct HitMap {
    layout: RefCell<Layout>,
    pointer: Cell<Option<Position>>,
}

impl HitMap {
    /// Forgets the previous frame. `pointer` is where this frame draws the hover (`None`:
    /// nowhere).
    pub fn reset(&self, pointer: Option<Position>) {
        *self.layout.borrow_mut() = Layout::default();
        self.pointer.set(pointer);
    }

    /// Where the frame being drawn shows the hover.
    pub fn pointer(&self) -> Option<Position> {
        self.pointer.get()
    }

    pub fn tab(&self, area: Rect, index: usize) {
        self.layout.borrow_mut().tabs.push((area, index));
    }

    pub fn table(&self, hit: TableHit) {
        self.layout.borrow_mut().tables.push(hit);
    }

    pub fn log(&self, area: Rect, pane: LogPane) {
        self.layout.borrow_mut().logs.push((area, pane));
    }

    pub fn modal(&self, hit: ModalHit) {
        self.layout.borrow_mut().modal = Some(hit);
    }

    /// A copy of the last frame's layout.
    pub fn layout(&self) -> Layout {
        self.layout.borrow().clone()
    }

    /// The row or modal option at `(x, y)`, if any.
    pub fn hover(&self, x: u16, y: u16) -> Option<Hover> {
        match self.at(x, y)? {
            Hit::Row { pane, index, .. } => Some(Hover::Row { pane, index }),
            Hit::Option(i) => Some(Hover::Option(i)),
            _ => None,
        }
    }

    /// What is at `(x, y)`. While a modal is drawn only the modal counts.
    pub fn at(&self, x: u16, y: u16) -> Option<Hit> {
        let layout = self.layout.borrow();
        let p = Position::new(x, y);
        if let Some(modal) = &layout.modal {
            if let Some((_, key)) = modal.buttons.iter().find(|(r, _)| r.contains(p)) {
                return Some(Hit::Button(*key));
            }
            if let Some((_, i)) = modal.options.iter().find(|(r, _)| r.contains(p)) {
                return Some(Hit::Option(*i));
            }
            return modal.area.contains(p).then_some(Hit::Modal);
        }
        if let Some((_, i)) = layout.tabs.iter().find(|(r, _)| r.contains(p)) {
            return Some(Hit::Tab(*i));
        }
        for t in &layout.tables {
            if !t.area.contains(p) {
                continue;
            }
            if let Some(row) = t.rows.iter().find(|r| r.area.contains(p)) {
                let checkbox = t.checkbox.is_some_and(|(from, to)| (from..to).contains(&x));
                return Some(Hit::Row {
                    pane: t.pane,
                    index: row.index,
                    checkbox,
                });
            }
            return Some(Hit::Pane(t.pane));
        }
        layout
            .logs
            .iter()
            .find(|(r, _)| r.contains(p))
            .map(|(_, pane)| Hit::Log(*pane))
    }
}
