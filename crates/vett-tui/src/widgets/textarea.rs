//! A multi-line text editor: lines, a cursor, and a viewport that follows it.
//!
//! Keys ([`TextArea::key`]): printable characters (shift included) insert; `enter` splits the
//! line and keeps its leading whitespace; `tab` inserts two spaces and `shift+tab` removes up
//! to two leading ones; `backspace`/`delete` erase (joining lines at their ends); the arrows
//! move (left/right wrap across lines, up/down keep the column); `home`/`end` go to the line
//! ends, `ctrl+home`/`ctrl+end` to the text ends, `pgup`/`pgdn` a page; `ctrl+u` clears the
//! line. [`TextArea::paste`] inserts verbatim (no auto-indent). The widget holds only the text;
//! saving, cancelling and any other key are the owner's business.
//!
//! Columns are chars; the cursor and horizontal scroll use display width, so wide characters
//! stay aligned (combining marks are not special-cased).

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

/// Spaces a `tab` inserts.
const INDENT: &str = "  ";

/// An error to show under the text: the message, and the 0-based row to mark.
#[derive(Debug, Clone, Copy)]
pub struct TextAreaError<'a> {
    pub message: &'a str,
    pub row: Option<usize>,
}

/// Editable multi-line text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextArea {
    lines: Vec<String>,
    row: usize,
    col: usize,
    /// The column up/down try to keep across shorter lines.
    want: usize,
    /// First visible row / display column; written while drawing and following the cursor.
    top: Cell<usize>,
    left: Cell<usize>,
    /// Size of the text viewport at the last draw (rows, columns).
    view: Cell<(usize, usize)>,
}

impl Default for TextArea {
    fn default() -> Self {
        Self::new("")
    }
}

fn char_width(c: char) -> usize {
    Span::raw(c.to_string()).width()
}

impl TextArea {
    /// Text to edit, the cursor at its start.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        if lines.is_empty() {
            lines.push(String::new());
        }
        Self {
            lines,
            row: 0,
            col: 0,
            want: 0,
            top: Cell::new(0),
            left: Cell::new(0),
            view: Cell::new((0, 0)),
        }
    }

    /// The whole text (lines joined with `\n`).
    #[must_use]
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Cursor as (row, column in chars), both 0-based.
    #[must_use]
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// Puts the cursor at (`row`, `col`), clamped into the text.
    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.row = row.min(self.lines.len() - 1);
        self.col = col.min(self.line_len(self.row));
        self.want = self.col;
        self.follow();
    }

    /// First visible row and display column.
    #[must_use]
    pub fn scroll(&self) -> (usize, usize) {
        (self.top.get(), self.left.get())
    }

    /// Scrolls the viewport by `rows` without moving the cursor (the mouse wheel).
    pub fn scroll_rows(&self, rows: isize) {
        let last = self.lines.len() - 1;
        self.top
            .set(self.top.get().saturating_add_signed(rows).min(last));
    }

    fn line_len(&self, row: usize) -> usize {
        self.lines[row].chars().count()
    }

    fn byte_at(&self, row: usize, col: usize) -> usize {
        self.lines[row]
            .char_indices()
            .nth(col)
            .map_or(self.lines[row].len(), |(b, _)| b)
    }

    fn page(&self) -> usize {
        self.view.get().0.max(2) - 1
    }

    /// Edits or moves with `key`; false when the key is none of the editor's.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let last = self.lines.len() - 1;
        let mut vertical = false;
        match key.code {
            KeyCode::Char('u') if ctrl => {
                self.lines[self.row].clear();
                self.col = 0;
            }
            KeyCode::Char(c) if !ctrl && !alt => self.insert_char(c),
            KeyCode::Enter => self.split_line(true),
            KeyCode::Tab => INDENT.chars().for_each(|c| self.insert_char(c)),
            KeyCode::BackTab => self.unindent(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left if self.col > 0 => self.col -= 1,
            KeyCode::Left if self.row > 0 => {
                self.row -= 1;
                self.col = self.line_len(self.row);
            }
            KeyCode::Right if self.col < self.line_len(self.row) => self.col += 1,
            KeyCode::Right if self.row < last => {
                self.row += 1;
                self.col = 0;
            }
            KeyCode::Left | KeyCode::Right => {}
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                let by = if matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
                    self.page()
                } else {
                    1
                };
                self.row = if matches!(key.code, KeyCode::Up | KeyCode::PageUp) {
                    self.row.saturating_sub(by)
                } else {
                    (self.row + by).min(last)
                };
                self.col = self.want.min(self.line_len(self.row));
                vertical = true;
            }
            KeyCode::Home if ctrl => (self.row, self.col) = (0, 0),
            KeyCode::End if ctrl => (self.row, self.col) = (last, self.line_len(last)),
            KeyCode::Home => self.col = 0,
            KeyCode::End => self.col = self.line_len(self.row),
            _ => return false,
        }
        if !vertical {
            self.want = self.col;
        }
        self.follow();
        true
    }

    /// Inserts pasted text verbatim: newlines split lines (no auto-indent), tabs become two
    /// spaces, other control characters are dropped.
    pub fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        for c in text.chars() {
            match c {
                '\n' => self.split_line(false),
                '\t' => INDENT.chars().for_each(|c| self.insert_char(c)),
                c if c.is_control() => {}
                c => self.insert_char(c),
            }
        }
        self.want = self.col;
        self.follow();
    }

    fn insert_char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        let at = self.byte_at(self.row, self.col);
        self.lines[self.row].insert(at, c);
        self.col += 1;
    }

    fn split_line(&mut self, indent: bool) {
        let at = self.byte_at(self.row, self.col);
        let rest = self.lines[self.row].split_off(at);
        let lead: String = if indent {
            self.lines[self.row]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect()
        } else {
            String::new()
        };
        self.col = lead.chars().count();
        self.row += 1;
        self.lines.insert(self.row, format!("{lead}{rest}"));
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            self.col -= 1;
            let at = self.byte_at(self.row, self.col);
            self.lines[self.row].remove(at);
        } else if self.row > 0 {
            let line = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.line_len(self.row);
            self.lines[self.row].push_str(&line);
        }
    }

    fn delete(&mut self) {
        if self.col < self.line_len(self.row) {
            let at = self.byte_at(self.row, self.col);
            self.lines[self.row].remove(at);
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
        }
    }

    fn unindent(&mut self) {
        let n = self.lines[self.row]
            .chars()
            .take(INDENT.len())
            .take_while(|c| *c == ' ')
            .count();
        self.lines[self.row].drain(..n);
        self.col = self.col.saturating_sub(n);
    }

    /// Scrolls the viewport just enough to show the cursor.
    fn follow(&self) {
        let (h, w) = self.view.get();
        if h == 0 || w == 0 {
            // Not drawn yet: the first draw follows the cursor.
            return;
        }
        if self.row < self.top.get() {
            self.top.set(self.row);
        } else if self.row >= self.top.get() + h {
            self.top.set(self.row + 1 - h);
        }
        let x = self.cursor_x();
        if x < self.left.get() {
            self.left.set(x);
        } else if x >= self.left.get() + w {
            self.left.set(x + 1 - w);
        }
    }

    fn cursor_x(&self) -> usize {
        self.lines[self.row]
            .chars()
            .take(self.col)
            .map(char_width)
            .sum()
    }

    /// Draws the editor in `area` (bordered, titled, with a line-number gutter). `error`
    /// shows under the text with its row marked. Records the viewport size and places the
    /// terminal cursor.
    pub fn render(
        &self,
        frame: &mut Frame,
        area: Rect,
        title: Line<'_>,
        error: Option<TextAreaError<'_>>,
    ) {
        let block = Block::bordered()
            .title(title)
            .border_style(Style::new().cyan());
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let footer = u16::from(error.is_some() && inner.height > 1);
        let [text, msg] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(footer)]).areas(inner);
        let gutter = u16::try_from(self.lines.len().to_string().len())
            .unwrap_or(5)
            .saturating_add(2);
        let [gutter_area, body] = Layout::horizontal([
            Constraint::Length(gutter.min(text.width)),
            Constraint::Fill(1),
        ])
        .areas(text);
        let size = (usize::from(body.height), usize::from(body.width));
        if self.view.replace(size) != size {
            self.follow();
        }
        let (top, left) = self.scroll();
        let bad = error.and_then(|e| e.row);
        let mut numbers = Vec::new();
        let mut rows = Vec::new();
        for (i, line) in self.lines.iter().enumerate().skip(top).take(size.0) {
            let style = if bad == Some(i) {
                Style::new().red().bold()
            } else {
                Style::new()
            };
            numbers.push(
                Line::from(format!("{:>1$} ", i + 1, usize::from(gutter) - 2)).style(
                    if bad == Some(i) {
                        Style::new().red().bold()
                    } else {
                        Style::new().dark_gray()
                    },
                ),
            );
            rows.push(Line::from(visible(line, left, size.1)).style(style));
        }
        frame.render_widget(Paragraph::new(numbers), gutter_area);
        frame.render_widget(Paragraph::new(rows), body);
        if let Some(e) = error.filter(|_| footer == 1) {
            frame.render_widget(Paragraph::new(Line::from(e.message.to_string()).red()), msg);
        }
        let (cx, cy) = (self.cursor_x(), self.row);
        if cy >= top && cy < top + size.0 && cx >= left && cx < left + size.1 {
            // In range of the viewport, so these fit a u16.
            let x = body.x + u16::try_from(cx - left).unwrap_or(0);
            let y = body.y + u16::try_from(cy - top).unwrap_or(0);
            frame.set_cursor_position(Position::new(x, y));
        }
    }
}

/// The part of `line` from display column `left`, at most `width` columns.
fn visible(line: &str, left: usize, width: usize) -> String {
    let mut out = String::new();
    let (mut x, mut used) = (0, 0);
    for c in line.chars() {
        let w = char_width(c);
        if x >= left && used + w <= width {
            out.push(c);
            used += w;
        } else if x >= left {
            break;
        }
        x += w;
    }
    out
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn type_str(t: &mut TextArea, s: &str) {
        for c in s.chars() {
            let code = if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            };
            assert!(t.key(k(code)));
        }
    }

    #[test]
    fn text_round_trips_including_trailing_newline() {
        for s in ["", "a", "a\nb", "a\n\nb\n"] {
            assert_eq!(TextArea::new(s).text(), s);
        }
    }

    #[test]
    fn typing_inserts_at_the_cursor_with_shift() {
        let mut t = TextArea::new("ac");
        t.key(k(KeyCode::Right));
        t.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT));
        assert_eq!(t.text(), "aBc");
        assert_eq!(t.cursor(), (0, 2));
    }

    #[test]
    fn enter_keeps_indent_and_splits_the_line() {
        let mut t = TextArea::new("  {\"a\": 1}");
        t.set_cursor(0, 3);
        t.key(k(KeyCode::Enter));
        assert_eq!(t.lines(), ["  {", "  \"a\": 1}"]);
        assert_eq!(t.cursor(), (1, 2));
    }

    #[test]
    fn tab_inserts_two_spaces_and_backtab_removes_them() {
        let mut t = TextArea::new("x");
        t.key(k(KeyCode::Tab));
        assert_eq!(t.text(), "  x");
        t.key(k(KeyCode::BackTab));
        assert_eq!(t.text(), "x");
        assert_eq!(t.cursor(), (0, 0));
    }

    #[test]
    fn backspace_and_delete_join_lines() {
        let mut t = TextArea::new("ab\ncd");
        t.set_cursor(1, 0);
        t.key(k(KeyCode::Backspace));
        assert_eq!(t.text(), "abcd");
        assert_eq!(t.cursor(), (0, 2));
        t.set_cursor(0, 4);
        t.key(k(KeyCode::Delete));
        assert_eq!(t.text(), "abcd");
        let mut t = TextArea::new("ab\ncd");
        t.set_cursor(0, 2);
        t.key(k(KeyCode::Delete));
        assert_eq!(t.text(), "abcd");
        t.set_cursor(0, 0);
        t.key(k(KeyCode::Backspace));
        assert_eq!(t.text(), "abcd");
    }

    #[test]
    fn arrows_wrap_across_lines_and_keep_the_column() {
        let mut t = TextArea::new("long line\nx\nanother");
        t.set_cursor(0, 7);
        t.key(k(KeyCode::Down));
        assert_eq!(t.cursor(), (1, 1));
        t.key(k(KeyCode::Down));
        assert_eq!(t.cursor(), (2, 7), "the wanted column comes back");
        t.set_cursor(1, 1);
        t.key(k(KeyCode::Right));
        assert_eq!(t.cursor(), (2, 0));
        t.key(k(KeyCode::Left));
        assert_eq!(t.cursor(), (1, 1));
    }

    #[test]
    fn home_end_and_ctrl_home_end() {
        let mut t = TextArea::new("ab\ncd");
        t.set_cursor(0, 1);
        t.key(k(KeyCode::End));
        assert_eq!(t.cursor(), (0, 2));
        t.key(k(KeyCode::Home));
        assert_eq!(t.cursor(), (0, 0));
        t.key(ctrl(KeyCode::End));
        assert_eq!(t.cursor(), (1, 2));
        t.key(ctrl(KeyCode::Home));
        assert_eq!(t.cursor(), (0, 0));
    }

    #[test]
    fn ctrl_u_clears_the_line_and_other_ctrl_keys_are_not_text() {
        let mut t = TextArea::new("abc\ndef");
        t.set_cursor(1, 2);
        t.key(ctrl(KeyCode::Char('u')));
        assert_eq!(t.text(), "abc\n");
        assert!(!t.key(ctrl(KeyCode::Char('s'))));
        assert!(!t.key(k(KeyCode::Esc)));
        assert_eq!(t.text(), "abc\n");
    }

    #[test]
    fn unicode_is_edited_by_char_not_byte() {
        let mut t = TextArea::new("");
        type_str(&mut t, "héllo→日本");
        assert_eq!(t.cursor(), (0, 8));
        t.key(k(KeyCode::Left));
        t.key(k(KeyCode::Backspace));
        assert_eq!(t.text(), "héllo→本");
        t.key(k(KeyCode::Home));
        t.key(k(KeyCode::Right));
        t.key(k(KeyCode::Delete));
        assert_eq!(t.text(), "hllo→本");
    }

    #[test]
    fn paste_inserts_verbatim_without_auto_indent() {
        let mut t = TextArea::new("  a");
        t.set_cursor(0, 3);
        t.paste("x\r\n\ty\u{7}z");
        assert_eq!(t.lines(), ["  ax", "  yz"]);
        assert_eq!(t.cursor(), (1, 4));
    }

    #[test]
    fn scroll_follows_the_cursor_vertically_and_horizontally() {
        let text = (0..50)
            .map(|i| format!("{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut t = TextArea::new(&text);
        t.view.set((10, 20));
        for _ in 0..25 {
            t.key(k(KeyCode::Down));
        }
        assert_eq!(t.scroll().0, 16, "cursor on the last visible row");
        for _ in 0..25 {
            t.key(k(KeyCode::Up));
        }
        assert_eq!(t.scroll().0, 0);
        type_str(&mut t, &"y".repeat(30));
        assert_eq!(t.cursor().1, 30);
        assert_eq!(t.scroll().1, 11, "cursor on the last visible column");
        t.key(k(KeyCode::Home));
        assert_eq!(t.scroll().1, 0);
    }

    #[test]
    fn page_keys_move_a_page_and_wheel_scrolls_without_moving_the_cursor() {
        let text = vec!["l"; 100].join("\n");
        let mut t = TextArea::new(&text);
        t.view.set((10, 20));
        t.key(k(KeyCode::PageDown));
        assert_eq!(t.cursor().0, 9);
        t.key(k(KeyCode::PageUp));
        assert_eq!(t.cursor().0, 0);
        t.scroll_rows(30);
        assert_eq!((t.scroll().0, t.cursor().0), (30, 0));
        t.scroll_rows(-100);
        assert_eq!(t.scroll().0, 0);
    }

    #[test]
    fn render_shows_gutter_cursor_and_error_row() {
        let mut t = TextArea::new("{\n  bad\n}");
        t.set_cursor(1, 5);
        let mut term = Terminal::new(TestBackend::new(30, 8)).unwrap();
        let err = TextAreaError {
            message: "oops",
            row: Some(1),
        };
        term.draw(|f| t.render(f, f.area(), Line::from(" JSON "), Some(err)))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let row = |y: u16| -> String { (0..30).map(|x| buf[(x, y)].symbol()).collect() };
        assert!(row(2).contains("2    bad"), "{}", row(2));
        assert!(row(6).contains("oops"), "{}", row(6));
        assert_eq!(buf[(5, 2)].fg, ratatui::style::Color::Red);
        term.backend_mut()
            .assert_cursor_position(Position::new(9, 2));
    }
}
