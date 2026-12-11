//! Overlays drawn on top of a view: a generic modal frame, a y/n confirm dialog and a
//! one-of-n picker. They hold only display state; what a choice does is up to the caller.

use std::cell::Cell;

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};

use super::hits::ModalHit;
use super::selection::{ListSelection, Nav};

/// A clickable key hint, drawn `[key label]` in a modal's bottom border. Clicking it presses
/// `code`, exactly like typing the key.
#[derive(Debug, Clone)]
pub struct Button {
    pub key: String,
    pub label: String,
    pub code: KeyCode,
    pub style: Style,
}

impl Button {
    pub fn new(
        key: impl Into<String>,
        label: impl Into<String>,
        code: KeyCode,
        style: Style,
    ) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            code,
            style,
        }
    }
}

/// The buttons as one line (` [y confirm] [n cancel] `) and each one's columns, relative to
/// the line's start.
pub(crate) fn buttons_line(buttons: &[Button]) -> (Line<'static>, Vec<(u16, u16, KeyCode)>) {
    let mut spans: Vec<Span<'static>> = vec![Span::from(" ")];
    let mut at: u16 = 1;
    let mut places = Vec::new();
    for b in buttons {
        let parts = [
            Span::from("["),
            Span::styled(b.key.clone(), b.style.bold()),
            Span::from(format!(" {}]", b.label)),
        ];
        let width: u16 = parts
            .iter()
            .map(|p| u16::try_from(p.width()).unwrap_or(u16::MAX))
            .sum();
        places.push((at, width, b.code));
        spans.extend(parts);
        spans.push(Span::from(" "));
        at = at.saturating_add(width + 1);
    }
    (Line::from(spans), places)
}

/// Screen rects of buttons drawn by [`buttons_line`] in the bottom border of `area`.
pub(crate) fn button_rects(area: Rect, places: &[(u16, u16, KeyCode)]) -> Vec<(Rect, KeyCode)> {
    let y = area.bottom().saturating_sub(1);
    let start = area.x.saturating_add(1);
    let end = area.right().saturating_sub(1);
    places
        .iter()
        .filter_map(|(at, w, code)| {
            let x = start.saturating_add(*at);
            let w = (*w).min(end.saturating_sub(x));
            (w > 0).then(|| (Rect::new(x, y, w, 1), *code))
        })
        .collect()
}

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

/// How a modal shows its lines.
#[derive(Debug, Clone, Copy, Default)]
struct LineOpts {
    /// Colour verdict markers.
    marks: bool,
    /// Keep lines whole and scroll them sideways instead of wrapping.
    nowrap: bool,
}

/// Draws `lines` in a centred, bordered box that fits the screen. Lines are wrapped first so
/// the height is exact; what does not fit scrolls (`scroll` is the first shown line, clamped)
/// and the border says so. The buttons sit in the bottom border, so they are never cut off.
fn render_scrolling(
    frame: &mut Frame,
    title: Line<'_>,
    lines: &[String],
    buttons: &[Button],
    border: Style,
    scroll: &Scroll,
    opts: LineOpts,
) -> ModalHit {
    let LineOpts { marks, nowrap } = opts;
    let width = frame.area().width.saturating_sub(8).clamp(20, 100);
    let inner = usize::from(width.saturating_sub(2));
    let style = |l: String| if marks { marked(&l) } else { Line::from(l) };
    if nowrap {
        // Long lines stay whole; h/l scroll them sideways.
        let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        let max_x = u16::try_from(longest.saturating_sub(inner)).unwrap_or(u16::MAX);
        scroll.max_x.set(max_x);
        let x = scroll.x.min(max_x);
        let text: Vec<Line> = lines
            .iter()
            .map(|l| style(l.chars().skip(usize::from(x)).collect()))
            .collect();
        let mut title = title;
        if max_x > 0 {
            title.push_span(Span::from(format!("· h/l ◀ {x}/{max_x} ▶ ")));
        }
        return render_scrolling_lines(frame, title, text, buttons, border, scroll, width);
    }
    let text: Vec<Line> = lines
        .iter()
        .flat_map(|l| wrap(l, inner))
        .map(style)
        .collect();
    render_scrolling_lines(frame, title, text, buttons, border, scroll, width)
}

/// [`render_scrolling`] of lines that fit `width` already (longer ones are cut).
pub fn render_scrolling_lines(
    frame: &mut Frame,
    title: Line<'_>,
    text: Vec<Line<'_>>,
    buttons: &[Button],
    border: Style,
    scroll: &Scroll,
    width: u16,
) -> ModalHit {
    let screen = frame.area();
    let total = u16::try_from(text.len()).unwrap_or(u16::MAX);
    let height = total
        .saturating_add(2)
        .min(screen.height.saturating_sub(2).max(3));
    let visible = height.saturating_sub(2).max(1);
    let max_scroll = total.saturating_sub(visible);
    scroll.max.set(max_scroll);
    let offset = scroll.offset.min(max_scroll);
    let area = centered(screen, width, height);
    frame.render_widget(Clear, area);
    let (hint, places) = buttons_line(buttons);
    let mut block = Block::bordered()
        .title(title)
        .title_bottom(hint)
        .border_style(border);
    if max_scroll > 0 {
        let last = (offset + visible).min(total);
        block = block.title_bottom(
            Line::from(format!(" {}-{last}/{total} j/k ", offset + 1)).right_aligned(),
        );
    }
    frame.render_widget(Paragraph::new(text).block(block).scroll((offset, 0)), area);
    ModalHit {
        area,
        options: Vec::new(),
        buttons: button_rects(area, &places),
    }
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
    /// Columns scrolled sideways (no-wrap dialogs only).
    pub x: u16,
    max_x: Cell<u16>,
}

impl Scroll {
    /// Moves by `nav`, within the range learnt at the last draw.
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

    /// Scrolls sideways by 8 columns, within the range learnt at the last draw.
    pub fn pan(&mut self, right: bool) {
        let x = if right {
            self.x.saturating_add(8)
        } else {
            self.x.saturating_sub(8)
        };
        self.x = x.min(self.max_x.get());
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
    /// What `esc` does when it is not "cancel" (it only closes the dialog).
    pub esc_label: Option<String>,
    /// A second confirming key and what it does (see `App::confirm_alt`).
    pub alt: Option<(char, String)>,
    /// Extra action keys shown as cyan buttons (see `App::confirm_with`).
    pub extras: Vec<(char, String)>,
    /// Colours verdict markers (`✔`, `✘`, `●`) in the lines.
    pub marks: bool,
    /// Lines are not wrapped; h/l scroll them sideways.
    pub nowrap: bool,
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
            esc_label: None,
            alt: None,
            extras: Vec::new(),
            marks: false,
            nowrap: false,
            scroll: Scroll::default(),
        }
    }

    /// Keeps long lines whole and scrolls them sideways with h/l.
    #[must_use]
    pub fn with_nowrap(mut self) -> Self {
        self.nowrap = true;
        self
    }

    /// A second key that confirms differently (e.g. `f`: post all, allowing stale heads).
    #[must_use]
    pub fn with_alt(mut self, key: char, label: impl Into<String>) -> Self {
        self.alt = Some((key, label.into()));
        self
    }

    /// Adds an extra action button (`key`, `label`) handled by `App::confirm_with`.
    #[must_use]
    pub fn with_extra(mut self, key: char, label: impl Into<String>) -> Self {
        self.extras.push((key, label.into()));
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

    /// `esc` is labelled `label` (it still only closes the dialog).
    #[must_use]
    pub fn with_esc(mut self, label: impl Into<String>) -> Self {
        self.esc_label = Some(label.into());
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

    /// The key-hint buttons, in order: confirm, the second key, then `n` and `esc`.
    pub fn buttons(&self) -> Vec<Button> {
        let green = Style::new().green();
        let mut buttons = vec![Button::new(
            self.key.to_string(),
            self.key_label.clone(),
            KeyCode::Char(self.key),
            green,
        )];
        if let Some((key, label)) = &self.alt {
            buttons.push(Button::new(
                key.to_string(),
                label.clone(),
                KeyCode::Char(*key),
                green,
            ));
        }
        let cyan = Style::new().cyan();
        for (key, label) in &self.extras {
            buttons.push(Button::new(
                key.to_string(),
                label.clone(),
                KeyCode::Char(*key),
                cyan,
            ));
        }
        let esc = self
            .esc_label
            .clone()
            .unwrap_or_else(|| "cancel".to_string());
        match &self.no_label {
            Some(label) => buttons.extend([
                Button::new(
                    "n",
                    label.clone(),
                    KeyCode::Char('n'),
                    Style::new().yellow(),
                ),
                Button::new("esc", esc, KeyCode::Esc, Style::new().red()),
            ]),
            None => buttons.push(Button::new("n/esc", esc, KeyCode::Esc, Style::new().red())),
        }
        buttons
    }

    pub fn render(&self, frame: &mut Frame) -> ModalHit {
        render_scrolling(
            frame,
            Line::from(format!(" {} ", self.title)),
            &self.lines,
            &self.buttons(),
            Style::new().yellow(),
            &self.scroll,
            LineOpts {
                marks: self.marks,
                nowrap: self.nowrap,
            },
        )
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

    pub fn render(&self, frame: &mut Frame) -> ModalHit {
        render_scrolling(
            frame,
            Line::from(format!(" {} ", self.title).bold()),
            &self.lines,
            &[Button::new(
                "enter/esc",
                "close",
                KeyCode::Enter,
                Style::new().green(),
            )],
            Style::new().red().bold(),
            &self.scroll,
            LineOpts::default(),
        )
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

    /// Highlights option `index` (a click).
    pub fn set_cursor(&mut self, index: usize) {
        self.selection.set_cursor(index, self.options.len());
    }

    pub fn render(&self, frame: &mut Frame) -> ModalHit {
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
        let (hint, places) = buttons_line(&[
            Button::new("enter", "choose", KeyCode::Enter, Style::new().green()),
            Button::new("esc", "cancel", KeyCode::Esc, Style::new().red()),
        ]);
        let block = Block::bordered()
            .title(format!(" {} ", self.title))
            .title_bottom(hint)
            .border_style(Style::new().yellow());
        let inner = block.inner(area);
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
        ModalHit {
            area,
            options: option_rects(inner, state.offset(), self.options.len()),
            buttons: button_rects(area, &places),
        }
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

    /// Highlights option `index` and checks or unchecks it (a click).
    pub fn click(&mut self, index: usize) {
        self.selection.set_cursor(index, self.items.len());
        self.toggle();
    }

    pub fn render(&self, frame: &mut Frame) -> ModalHit {
        let screen = frame.area();
        let height = u16::try_from(self.items.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2)
            .min(screen.height.saturating_sub(2).max(3));
        let width = screen.width.saturating_sub(8).clamp(20, 80);
        let area = centered(screen, width, height);
        frame.render_widget(Clear, area);
        let (hint, places) = buttons_line(&[
            Button::new("space", "toggle", KeyCode::Char(' '), Style::new().cyan()),
            Button::new("enter", "apply", KeyCode::Enter, Style::new().green()),
            Button::new("esc", "cancel", KeyCode::Esc, Style::new().red()),
        ]);
        let block = Block::bordered()
            .title(format!(" {} ", self.title))
            .title_bottom(hint)
            .border_style(Style::new().yellow());
        let inner = block.inner(area);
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
        ModalHit {
            area,
            options: option_rects(inner, state.offset(), self.items.len()),
            buttons: button_rects(area, &places),
        }
    }
}

/// Screen rows of the options a list drew in `inner`, from `offset`.
pub(crate) fn option_rects(inner: Rect, offset: usize, len: usize) -> Vec<(Rect, usize)> {
    (offset..len.min(offset + usize::from(inner.height)))
        .map(|i| {
            let y = inner.y + u16::try_from(i - offset).unwrap_or(u16::MAX);
            (Rect::new(inner.x, y, inner.width, 1), i)
        })
        .collect()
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
        terminal
            .draw(|f| {
                dialog.render(f);
            })
            .unwrap();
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
    fn a_nowrap_dialog_keeps_lines_whole_and_scrolls_sideways() {
        let long = format!("remove  /wt/{} (merged into main)", "x".repeat(80));
        let mut dialog = ConfirmDialog::new("Suggested", vec![long, "short".into()]).with_nowrap();
        let first = screen(&dialog, 60, 12);
        assert!(first.contains("remove  /wt/x"), "{first}");
        assert!(!first.contains("merged into main"), "{first}");
        assert_eq!(first.matches("short").count(), 1, "{first}");
        assert!(first.contains("h/l"), "{first}");
        for _ in 0..20 {
            dialog.scroll.pan(true);
        }
        let right = screen(&dialog, 60, 12);
        assert!(right.contains("merged into main)"), "{right}");
        assert!(!right.contains("remove  /wt"), "{right}");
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
