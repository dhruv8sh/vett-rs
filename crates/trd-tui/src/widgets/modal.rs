//! Overlays drawn on top of a view: a generic modal frame, a y/n confirm dialog and a
//! one-of-n picker. They hold only display state; what a choice does is up to the caller.

use std::cell::Cell;

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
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

/// Hard-wraps `line` to `width` characters (an empty line stays one line).
fn wrap(line: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    chars
        .chunks(width.max(1))
        .map(|c| c.iter().collect())
        .collect()
}

/// Draws `lines` in a centred, bordered box that fits the screen. Lines are wrapped first so
/// the height is exact; what does not fit scrolls (`scroll` is the first shown line, clamped)
/// and the border says so. `hint` sits in the bottom border, so it is never cut off. Returns
/// the largest useful scroll offset.
fn render_scrolling(
    frame: &mut Frame,
    title: Line<'_>,
    lines: &[String],
    hint: Line<'_>,
    border: Style,
    scroll: u16,
    marks: bool,
) -> u16 {
    let screen = frame.area();
    let width = screen.width.saturating_sub(8).clamp(20, 100);
    let inner = usize::from(width.saturating_sub(2));
    let wrapped: Vec<String> = lines.iter().flat_map(|l| wrap(l, inner)).collect();
    let total = u16::try_from(wrapped.len()).unwrap_or(u16::MAX);
    let height = total
        .saturating_add(2)
        .min(screen.height.saturating_sub(2).max(3));
    let visible = height.saturating_sub(2).max(1);
    let max_scroll = total.saturating_sub(visible);
    let scroll = scroll.min(max_scroll);
    let area = centered(screen, width, height);
    frame.render_widget(Clear, area);
    let mut block = Block::bordered()
        .title(title)
        .title_bottom(hint)
        .border_style(border);
    if max_scroll > 0 {
        let last = (scroll + visible).min(total);
        block = block.title_bottom(
            Line::from(format!(" {}-{last}/{total} j/k ", scroll + 1)).right_aligned(),
        );
    }
    let text: Vec<Line> = wrapped
        .into_iter()
        .map(|l| if marks { marked(&l) } else { Line::from(l) })
        .collect();
    frame.render_widget(Paragraph::new(text).block(block).scroll((scroll, 0)), area);
    max_scroll
}

/// `line` with verdict markers in their colours: green `✔`, red `✘`, yellow `●`.
fn marked(line: &str) -> Line<'static> {
    let mut spans: Vec<Span> = Vec::new();
    let mut plain = String::new();
    for c in line.chars() {
        let style = match c {
            '✔' => Style::new().green(),
            '✘' => Style::new().red(),
            '●' => Style::new().yellow(),
            _ => {
                plain.push(c);
                continue;
            }
        };
        if !plain.is_empty() {
            spans.push(Span::from(std::mem::take(&mut plain)));
        }
        spans.push(Span::styled(c.to_string(), style));
    }
    if !plain.is_empty() {
        spans.push(Span::from(plain));
    }
    Line::from(spans)
}

/// A scroll position over a modal's lines; the largest offset is learnt when drawn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scroll {
    pub offset: u16,
    max: Cell<u16>,
}

impl Scroll {
    pub fn nav(&mut self, nav: Nav) {
        let max = self.max.get();
        self.offset = match nav {
            Nav::Up => self.offset.saturating_sub(1),
            Nav::Down => self.offset.saturating_add(1),
            Nav::PageUp => self.offset.saturating_sub(10),
            Nav::PageDown => self.offset.saturating_add(10),
            Nav::Top => 0,
            Nav::Bottom => max,
        }
        .min(max);
    }
}

/// "Are you sure?" with the exact consequences listed. `y` (or another [`key`](Self::key))
/// confirms, `n`/`esc` cancels; j/k and pgup/pgdn scroll a list longer than the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmDialog {
    pub title: String,
    /// What will happen, one line each (e.g. everything that will be posted).
    pub lines: Vec<String>,
    /// The key that confirms (`y` by default; `Y` works too then).
    pub key: char,
    /// What confirming does, shown next to the key.
    pub key_label: String,
    /// What `n` does when it is not "cancel" (see `App::confirm_or`).
    pub no_label: Option<String>,
    /// A second confirming key and what it does (see `App::confirm_alt`).
    pub alt: Option<(char, String)>,
    /// Colours verdict markers (`✔`, `✘`, `●`) in the lines.
    pub marks: bool,
    pub scroll: Scroll,
}

impl ConfirmDialog {
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            key: 'y',
            key_label: "confirm".to_string(),
            no_label: None,
            alt: None,
            marks: false,
            scroll: Scroll::default(),
        }
    }

    /// A second key that confirms differently (e.g. `f`: post all, allowing stale heads).
    #[must_use]
    pub fn with_alt(mut self, key: char, label: impl Into<String>) -> Self {
        self.alt = Some((key, label.into()));
        self
    }

    /// Colours verdict markers in the lines.
    #[must_use]
    pub fn with_marks(mut self) -> Self {
        self.marks = true;
        self
    }

    /// Whether `c` is the second confirming key.
    pub fn alt_confirms(&self, c: char) -> bool {
        self.alt.as_ref().is_some_and(|(k, _)| *k == c)
    }

    /// Confirms with `key` instead of `y` (e.g. `f` for "post anyway").
    #[must_use]
    pub fn with_key(mut self, key: char, label: impl Into<String>) -> Self {
        self.key = key;
        self.key_label = label.into();
        self
    }

    /// `n` does `label` (esc still cancels).
    #[must_use]
    pub fn with_no(mut self, label: impl Into<String>) -> Self {
        self.no_label = Some(label.into());
        self
    }

    /// Whether `c` confirms.
    pub fn confirms(&self, c: char) -> bool {
        c == self.key || (self.key == 'y' && c == 'Y')
    }

    pub fn render(&self, frame: &mut Frame) {
        let mut hint = vec![
            " ".into(),
            self.key.to_string().bold().green(),
            format!(" {}   ", self.key_label).into(),
        ];
        if let Some((key, label)) = &self.alt {
            hint.extend([
                key.to_string().bold().green(),
                format!(" {label}   ").into(),
            ]);
        }
        match &self.no_label {
            Some(label) => hint.extend([
                "n".bold().yellow(),
                format!(" {label}   ").into(),
                "esc".bold().red(),
                " cancel ".into(),
            ]),
            None => hint.extend(["n".bold().red(), "/esc cancel ".into()]),
        }
        let hint = Line::from(hint);
        let max = render_scrolling(
            frame,
            Line::from(format!(" {} ", self.title)),
            &self.lines,
            hint,
            Style::new().yellow(),
            self.scroll.offset,
            self.marks,
        );
        self.scroll.max.set(max);
    }
}

/// Something the user must read and acknowledge (e.g. "the review may already be posted").
/// Only `enter`/`esc` close it, so a stray key does not dismiss it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: Scroll,
}

impl Notice {
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            scroll: Scroll::default(),
        }
    }

    pub fn render(&self, frame: &mut Frame) {
        let max = render_scrolling(
            frame,
            Line::from(format!(" {} ", self.title).bold()),
            &self.lines,
            Line::from(" enter/esc close ".dim()),
            Style::new().red().bold(),
            self.scroll.offset,
            false,
        );
        self.scroll.max.set(max);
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

/// One option of a [`ChecklistPicker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecklistItem {
    /// What the option stands for (e.g. a label name); also how it is checked.
    pub key: String,
    /// A colour swatch drawn before the text, if any.
    pub swatch: Option<Color>,
    pub text: String,
    /// Dimmed text after `text` (e.g. a description).
    pub detail: String,
}

/// Check any number of options: j/k move, `space` toggles, `enter` confirms, `esc` cancels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecklistPicker {
    pub title: String,
    pub items: Vec<ChecklistItem>,
    pub selection: ListSelection,
}

impl ChecklistPicker {
    /// Starts with the options whose keys are in `checked` checked.
    pub fn new<'a>(
        title: impl Into<String>,
        items: Vec<ChecklistItem>,
        checked: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut selection = ListSelection::default();
        for key in checked {
            if items.iter().any(|i| i.key == key) && !selection.is_checked(key) {
                selection.toggle(key);
            }
        }
        Self {
            title: title.into(),
            items,
            selection,
        }
    }

    pub fn nav(&mut self, nav: Nav) {
        self.selection.nav(nav, self.items.len());
    }

    /// Checks or unchecks the highlighted option.
    pub fn toggle(&mut self) {
        if let Some(i) = self.selection.selected(self.items.len()) {
            let key = self.items[i].key.clone();
            self.selection.toggle(&key);
        }
    }

    /// Keys of the checked options, in option order.
    pub fn checked(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| self.selection.is_checked(&i.key))
            .map(|i| i.key.clone())
            .collect()
    }

    pub fn render(&self, frame: &mut Frame) {
        let screen = frame.area();
        let height = u16::try_from(self.items.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2)
            .min(screen.height.saturating_sub(2).max(3));
        let width = screen.width.saturating_sub(8).clamp(20, 80);
        let area = centered(screen, width, height);
        frame.render_widget(Clear, area);
        let block = Block::bordered()
            .title(format!(" {} ", self.title))
            .title_bottom(" space toggle · enter apply · esc cancel ")
            .border_style(Style::new().yellow());
        let items: Vec<ListItem> = self
            .items
            .iter()
            .map(|item| {
                let mark = if self.selection.is_checked(&item.key) {
                    "[x] "
                } else {
                    "[ ] "
                };
                let mut spans = vec![Span::from(mark)];
                if let Some(color) = item.swatch {
                    spans.push(Span::styled("██", Style::new().fg(color)));
                    spans.push(Span::from(" "));
                }
                spans.push(Span::from(item.text.clone()));
                if !item.detail.is_empty() {
                    spans.push(Span::from(format!("  {}", item.detail)).dim());
                }
                ListItem::new(Line::from(spans))
            })
            .collect();
        let list = List::new(items)
            .block(block)
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› ");
        let mut state =
            ListState::default().with_selected(self.selection.selected(self.items.len()));
        frame.render_stateful_widget(list, area, &mut state);
    }
}

/// `rrggbb` (an optional leading `#`) as a colour.
pub fn hex_color(hex: &str) -> Option<Color> {
    let hex = hex.trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Color::Rgb(byte(0)?, byte(2)?, byte(4)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn screen(dialog: &ConfirmDialog, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| dialog.render(f)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn a_long_dialog_scrolls_and_keeps_its_keys_visible() {
        let lines: Vec<String> = (1..=40).map(|i| format!("comment {i:02}")).collect();
        let mut dialog = ConfirmDialog::new("Post?", lines);
        let first = screen(&dialog, 60, 20);
        assert!(first.contains("comment 01"), "{first}");
        assert!(!first.contains("comment 40"));
        assert!(first.contains("y confirm"), "{first}");
        assert!(first.contains("1-16/40 j/k"), "{first}");
        dialog.scroll.nav(Nav::Bottom);
        let last = screen(&dialog, 60, 20);
        assert!(last.contains("comment 40"), "{last}");
        assert!(last.contains("y confirm"));
        // Scrolling never runs past the end.
        dialog.scroll.nav(Nav::PageDown);
        assert_eq!(screen(&dialog, 60, 20), last);
    }

    #[test]
    fn hex_colors() {
        assert_eq!(hex_color("d73a4a"), Some(Color::Rgb(0xd7, 0x3a, 0x4a)));
        assert_eq!(hex_color("#00ff10"), Some(Color::Rgb(0, 0xff, 0x10)));
        assert_eq!(hex_color("nope"), None);
        assert_eq!(hex_color("éééé"), None);
    }

    #[test]
    fn checklist_starts_with_known_keys_checked_and_toggles() {
        let item = |k: &str| ChecklistItem {
            key: k.into(),
            swatch: None,
            text: k.into(),
            detail: String::new(),
        };
        let mut p = ChecklistPicker::new("t", vec![item("a"), item("b")], ["b", "gone"]);
        assert_eq!(p.checked(), ["b"]);
        p.toggle();
        p.nav(Nav::Down);
        p.toggle();
        assert_eq!(p.checked(), ["a"]);
    }

    #[test]
    fn wrapped_lines_count_towards_the_height() {
        let long = "x".repeat(150);
        let dialog = ConfirmDialog::new("t", vec![long, "end".into()]);
        let out = screen(&dialog, 60, 30);
        assert!(out.contains("end"), "{out}");
        assert!(!out.contains("j/k"), "fits: {out}");
    }
}
