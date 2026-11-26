//! Overlays drawn on top of a view: a generic modal frame, a y/n confirm dialog and a
//! one-of-n picker. They hold only display state; what a choice does is up to the caller.

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Text};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap};

use super::selection::{ListSelection, Nav};

/// A `width` x `height` rectangle centred in `area` (clipped to it).
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let [row] = Layout::vertical([Constraint::Length(height.min(area.height))])
        .flex(Flex::Center)
        .areas(area);
    let [rect] = Layout::horizontal([Constraint::Length(width.min(area.width))])
        .flex(Flex::Center)
        .areas(row);
    rect
}

/// Clears a centred rectangle that fits `content_lines` (plus borders) and draws `text` in a
/// titled frame there.
pub fn render_modal<'a>(
    frame: &mut Frame,
    title: impl Into<Line<'a>>,
    text: impl Into<Text<'a>>,
    width: u16,
) {
    let text = text.into();
    let height = u16::try_from(text.lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let area = centered(frame.area(), width, height);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .title(title.into())
        .border_style(Style::new().yellow());
    frame.render_widget(
        Paragraph::new(text).block(block).wrap(Wrap { trim: false }),
        area,
    );
}

/// "Are you sure?" with the exact consequences listed. `y` (or another [`key`](Self::key))
/// confirms, `n`/`esc` cancels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmDialog {
    pub title: String,
    /// What will happen, one line each (e.g. everything that will be posted).
    pub lines: Vec<String>,
    /// The key that confirms (`y` by default; `Y` works too then).
    pub key: char,
    /// What confirming does, shown next to the key.
    pub key_label: String,
}

impl ConfirmDialog {
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            key: 'y',
            key_label: "confirm".to_string(),
        }
    }

    /// Confirms with `key` instead of `y` (e.g. `f` for "post anyway").
    #[must_use]
    pub fn with_key(mut self, key: char, label: impl Into<String>) -> Self {
        self.key = key;
        self.key_label = label.into();
        self
    }

    /// Whether `c` confirms.
    pub fn confirms(&self, c: char) -> bool {
        c == self.key || (self.key == 'y' && c == 'Y')
    }

    pub fn render(&self, frame: &mut Frame) {
        let mut text: Vec<Line> = self.lines.iter().map(|l| Line::from(l.as_str())).collect();
        text.push(Line::default());
        text.push(Line::from(vec![
            self.key.to_string().bold().green(),
            format!(" {}   ", self.key_label).into(),
            "n".bold().red(),
            "/esc cancel".into(),
        ]));
        let width = frame.area().width.saturating_sub(8).clamp(20, 100);
        render_modal(frame, format!(" {} ", self.title), text, width);
    }
}

/// Something the user must read and acknowledge (e.g. "the review may already be posted").
/// Only `enter`/`esc` close it, so a stray key does not dismiss it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub lines: Vec<String>,
}

impl Notice {
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
        }
    }

    pub fn render(&self, frame: &mut Frame) {
        let mut text: Vec<Line> = self.lines.iter().map(|l| Line::from(l.as_str())).collect();
        text.push(Line::default());
        text.push(Line::from("enter/esc close".dim()));
        let width = frame.area().width.saturating_sub(8).clamp(20, 100);
        let height = u16::try_from(text.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2);
        let area = centered(frame.area(), width, height);
        frame.render_widget(Clear, area);
        let block = Block::bordered()
            .title(format!(" {} ", self.title).bold())
            .border_style(Style::new().red().bold());
        frame.render_widget(
            Paragraph::new(text).block(block).wrap(Wrap { trim: false }),
            area,
        );
    }
}

/// Pick one of several options with j/k and `enter`; `esc` cancels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    pub title: String,
    pub options: Vec<String>,
    pub selection: ListSelection,
}

impl Picker {
    pub fn new(title: impl Into<String>, options: Vec<String>) -> Self {
        Self {
            title: title.into(),
            options,
            selection: ListSelection::default(),
        }
    }

    /// Starts with option `index` highlighted.
    #[must_use]
    pub fn with_cursor(mut self, index: usize) -> Self {
        self.selection.set_cursor(index, self.options.len());
        self
    }

    pub fn nav(&mut self, nav: Nav) {
        self.selection.nav(nav, self.options.len());
    }

    pub fn chosen(&self) -> Option<usize> {
        self.selection.selected(self.options.len())
    }

    pub fn render(&self, frame: &mut Frame) {
        let height = u16::try_from(self.options.len())
            .unwrap_or(u16::MAX)
            .saturating_add(3);
        let width = self
            .options
            .iter()
            .map(String::len)
            .chain([self.title.len(), 22])
            .max()
            .unwrap_or(20);
        let width = u16::try_from(width).unwrap_or(u16::MAX).saturating_add(6);
        let area = centered(frame.area(), width, height);
        frame.render_widget(Clear, area);
        let block = Block::bordered()
            .title(format!(" {} ", self.title))
            .title_bottom(" enter choose · esc cancel ")
            .border_style(Style::new().yellow());
        let items: Vec<ListItem> = self
            .options
            .iter()
            .map(|o| ListItem::new(o.as_str()))
            .collect();
        let list = List::new(items)
            .block(block)
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› ");
        let mut state = ListState::default().with_selected(self.chosen());
        frame.render_stateful_widget(list, area, &mut state);
    }
}
