//! A text input dialog: one or more labelled single-line fields. `tab`/`↓` and
//! `shift+tab`/`↑` move between fields, `←`/`→`/`home`/`end` move the cursor, `backspace`
//! and `delete` erase, `ctrl+u` clears the field, `enter` submits and `esc` cancels. It holds
//! only the typed text; what a submit does is up to the caller.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Position;
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use super::hits::ModalHit;
use super::modal::{Button, button_rects, buttons_line, centered};

/// One editable line of text with a cursor (a char index).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextField {
    pub label: String,
    /// Dimmed text shown while the field is empty (e.g. `YYYY-MM-DD`).
    pub hint: String,
    value: String,
    cursor: usize,
}

impl TextField {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..Self::default()
        }
    }

    /// Starts with `value`, the cursor at its end.
    #[must_use]
    pub fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self.cursor = self.value.chars().count();
        self
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    /// Replaces the text, the cursor at its end (a host's own text box, such as `vett-gui`'s).
    pub fn set_value(&mut self, value: &str) {
        value.clone_into(&mut self.value);
        self.cursor = self.value.chars().count();
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    fn byte_at(&self, char_index: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_index)
            .map_or(self.value.len(), |(b, _)| b)
    }

    /// Edits the field with `key`; false if the key is not an edit.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let len = self.value.chars().count();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                self.value.clear();
                self.cursor = 0;
            }
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = len,
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                let at = self.byte_at(self.cursor);
                self.value.insert(at, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_at(self.cursor);
                self.value.remove(at);
            }
            KeyCode::Delete if self.cursor < len => {
                let at = self.byte_at(self.cursor);
                self.value.remove(at);
            }
            KeyCode::Backspace | KeyCode::Delete => {}
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => return false,
        }
        true
    }
}

/// What a key did to an [`InputDialog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKey {
    /// `enter`: the caller reads the fields.
    Submit,
    /// `esc`: close without doing anything.
    Cancel,
    /// Edited or moved; keep the dialog open.
    Handled,
}

/// A titled box of [`TextField`]s, with an optional error line (e.g. a bad date).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDialog {
    pub title: String,
    pub fields: Vec<TextField>,
    pub focus: usize,
    pub error: Option<String>,
    /// What `enter` does, as its button says (`create`, `save`).
    pub submit: String,
}

impl InputDialog {
    pub fn new(title: impl Into<String>, fields: Vec<TextField>) -> Self {
        Self {
            title: title.into(),
            fields,
            focus: 0,
            error: None,
            submit: "ok".into(),
        }
    }

    #[must_use]
    pub fn with_submit(mut self, label: impl Into<String>) -> Self {
        self.submit = label.into();
        self
    }

    /// The text of field `index` (empty if there is none), trimmed.
    pub fn value(&self, index: usize) -> &str {
        self.fields.get(index).map_or("", |f| f.value().trim())
    }

    pub fn key(&mut self, key: KeyEvent) -> InputKey {
        let n = self.fields.len().max(1);
        match key.code {
            KeyCode::Enter => return InputKey::Submit,
            KeyCode::Esc => return InputKey::Cancel,
            KeyCode::Tab | KeyCode::Down => self.focus = (self.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Up => self.focus = (self.focus + n - 1) % n,
            _ => {
                if let Some(f) = self.fields.get_mut(self.focus)
                    && f.key(key)
                {
                    self.error = None;
                }
            }
        }
        InputKey::Handled
    }

    pub fn render(&self, frame: &mut Frame) -> ModalHit {
        let label_w = self
            .fields
            .iter()
            .map(|f| f.label.chars().count())
            .max()
            .unwrap_or(0);
        let width = frame.area().width.saturating_sub(8).clamp(30, 80);
        let rows = self.fields.len() + usize::from(self.error.is_some());
        let height = u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2);
        let area = centered(frame.area(), width, height);
        frame.render_widget(Clear, area);
        let (hint, places) = buttons_line(&[
            Button::new(
                "enter",
                self.submit.clone(),
                KeyCode::Enter,
                Style::new().green(),
            ),
            Button::new("tab", "next field", KeyCode::Tab, Style::new()),
            Button::new("esc", "cancel", KeyCode::Esc, Style::new().red()),
        ]);
        let block = Block::bordered()
            .title(format!(" {} ", self.title))
            .title_bottom(hint)
            .border_style(Style::new().yellow());
        let inner = block.inner(area);
        let text_w = usize::from(inner.width).saturating_sub(label_w + 2).max(1);
        let mut lines = Vec::new();
        let mut cursor_at = None;
        for (i, f) in self.fields.iter().enumerate() {
            let focused = i == self.focus;
            let label = format!("{:<label_w$}  ", f.label);
            let label = if focused {
                Span::styled(label, Style::new().bold().cyan())
            } else {
                Span::from(label)
            };
            // Scroll the text so the cursor stays visible.
            let skip = f.cursor().saturating_sub(text_w.saturating_sub(1));
            let shown: String = f.value().chars().skip(skip).take(text_w).collect();
            let text = if f.value().is_empty() {
                Span::from(f.hint.clone()).dim()
            } else {
                Span::from(shown)
            };
            lines.push(Line::from(vec![label, text]));
            if focused {
                let x = inner.x as usize + label_w + 2 + (f.cursor() - skip);
                cursor_at = Some(Position::new(
                    u16::try_from(x).unwrap_or(u16::MAX),
                    inner.y.saturating_add(u16::try_from(i).unwrap_or(u16::MAX)),
                ));
            }
        }
        if let Some(e) = &self.error {
            lines.push(Line::from(e.clone()).red());
        }
        frame.render_widget(Paragraph::new(lines).block(block), area);
        if let Some(p) = cursor_at
            && inner.contains(p)
        {
            frame.set_cursor_position(p);
        }
        ModalHit {
            area,
            options: Vec::new(),
            buttons: button_rects(area, &places),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn a_field_edits_at_its_cursor() {
        let mut f = TextField::new("t").with_value("ac");
        f.key(k(KeyCode::Left));
        f.key(k(KeyCode::Char('é')));
        assert_eq!(f.value(), "aéc");
        f.key(k(KeyCode::Backspace));
        f.key(k(KeyCode::Home));
        f.key(k(KeyCode::Delete));
        assert_eq!(f.value(), "c");
        f.key(k(KeyCode::Backspace)); // at 0: nothing
        assert_eq!(f.value(), "c");
        f.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!((f.value(), f.cursor()), ("", 0));
    }

    #[test]
    fn the_dialog_moves_focus_submits_and_cancels() {
        let mut d = InputDialog::new("T", vec![TextField::new("a"), TextField::new("b")]);
        d.error = Some("bad".into());
        assert_eq!(d.key(k(KeyCode::Char('x'))), InputKey::Handled);
        assert_eq!(d.error, None, "typing clears the error");
        d.key(k(KeyCode::Tab));
        d.key(k(KeyCode::Char('y')));
        d.key(k(KeyCode::Tab)); // wraps
        assert_eq!(d.focus, 0);
        d.key(k(KeyCode::BackTab));
        assert_eq!(d.focus, 1);
        assert_eq!((d.value(0), d.value(1), d.value(9)), ("x", "y", ""));
        assert_eq!(d.key(k(KeyCode::Enter)), InputKey::Submit);
        assert_eq!(d.key(k(KeyCode::Esc)), InputKey::Cancel);
    }
}
