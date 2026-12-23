//! How a form looks: its fields, a mark on the one with the keys, and under a rule the button
//! with the key that sends it. The fields scroll when they do not fit; the button stays.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Style, Stylize as _};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, ListItem, Paragraph, Widget as _};
use serde_json::{Map, Value as Json};

use super::form::{Target, field_value};
use super::mouse::{self, Click};
use super::render::{CURSOR, Ctx, Drawn, check_box, cut, list_skip, scrolled_list, text_width};
use super::widget::{FieldKind, FormFieldSpec};
use crate::theme::key_style;

/// The cells a form keeps for its values beside the labels.
const VALUE_ROOM: usize = 26;
/// The cells before a label: the mark of the field with the keys.
const MARK: usize = 2;
/// The key that sends a form from anywhere in it, as shown beside its button.
const SEND: &str = "ctrl+enter";

/// A form widget's parts.
#[derive(Clone, Copy)]
pub struct Form<'a> {
    pub id: &'a str,
    pub fields: &'a [FormFieldSpec],
    pub submit: &'a str,
}

/// The fields as lines.
#[derive(Default)]
struct Fields<'a> {
    lines: Vec<Line<'static>>,
    /// What a click on a line does.
    hits: Vec<(usize, Click)>,
    /// The line with the keys.
    at: Option<usize>,
    /// The field whose options are listed, and its line.
    list: Option<(usize, &'a FormFieldSpec)>,
}

/// What an option is called: one may be the empty text.
fn option_name(o: &str) -> String {
    if o.is_empty() { "–" } else { o }.to_owned()
}

/// `text` in `room` cells, underlined to its end so that an empty field shows too, and the
/// chars left out before it. With a cursor `at` a char, the part around that shows.
fn text_field(text: &str, at: Option<usize>, room: usize) -> (Vec<Span<'static>>, usize) {
    let chars: Vec<char> = text.chars().collect();
    let width = |c: char| text_width(c.encode_utf8(&mut [0; 4]));
    let fitting = |from: usize, room: usize| -> String {
        let mut used = 0;
        let fits = |c: &&char| {
            used += width(**c);
            used <= room
        };
        chars[from.min(chars.len())..]
            .iter()
            .take_while(fits)
            .collect()
    };
    let Some(at) = at else {
        if text_width(text) > room {
            let start = fitting(0, room.saturating_sub(1));
            return (vec![Span::from(format!("{start}…")).underlined()], 0);
        }
        let rest = " ".repeat(room - text_width(text));
        return (
            vec![
                Span::from(text.to_owned()).underlined(),
                Span::from(rest).underlined().dim(),
            ],
            0,
        );
    };
    let at = at.min(chars.len());
    let under = chars.get(at).map_or(" ".to_owned(), char::to_string);
    let (mut from, mut used) = (at, text_width(&under));
    while from > 0 && used + width(chars[from - 1]) <= room {
        from -= 1;
        used += width(chars[from]);
    }
    let after = fitting(at + 1, room.saturating_sub(used));
    let rest = " ".repeat(room.saturating_sub(used + text_width(&after)));
    let before: String = chars[from..at].iter().collect();
    (
        vec![
            Span::from(before).underlined(),
            Span::styled(under, CURSOR),
            Span::from(after + &rest).underlined(),
        ],
        from,
    )
}

/// `chars` in lines of `room` cells, broken after a space where there is one: where each
/// starts and ends. A line break is in neither line.
fn wrapped(chars: &[char], room: usize) -> Vec<(usize, usize)> {
    let width = |c: char| text_width(c.encode_utf8(&mut [0; 4]));
    let (mut out, mut start, mut used, mut space) = (Vec::new(), 0, 0, None);
    for (i, &c) in chars.iter().enumerate() {
        if c == '\n' {
            out.push((start, i));
            (start, used, space) = (i + 1, 0, None);
            continue;
        }
        if used + width(c) > room && i > start {
            let cut = space.unwrap_or(i);
            out.push((start, cut));
            start = cut;
            used = chars[cut..i].iter().copied().map(width).sum();
            space = None;
        }
        used += width(c);
        if c == ' ' {
            space = Some(i + 1);
        }
    }
    out.push((start, chars.len()));
    out
}

impl<'a> Form<'a> {
    fn values<'v>(self, cx: &'v Ctx<'_>) -> Option<&'v Map<String, Json>> {
        cx.values.get(self.id)
    }

    /// The cells of the labels beside values. A longer label goes on its own line, so that
    /// it does not push the values off a narrow form.
    fn label_width(self, width: usize) -> usize {
        let longest = width.saturating_sub(VALUE_ROOM + MARK).max(12);
        let widths = self.fields.iter().map(label_width);
        widths.filter(|w| *w <= longest).max().unwrap_or(0)
    }

    /// The fields, `width` cells wide; `spaced`: a blank line between them.
    fn lines(self, area: Rect, spaced: bool, cx: &Ctx<'_>) -> Fields<'a> {
        let width = usize::from(area.width);
        let label_w = self.label_width(width);
        // Where values start.
        let col = MARK + label_w + 2;
        let empty = Map::new();
        let values = self.values(cx).unwrap_or(&empty);
        let mut out = Fields::default();
        for (i, f) in self.fields.iter().enumerate() {
            if spaced && i > 0 {
                out.lines.push(Line::default());
            }
            let focused = cx.ui.is_focused(cx.root, self.id, Target::Field(i));
            if focused {
                out.at = Some(out.lines.len());
            }
            let v = field_value(values, f);
            let mark = || {
                if focused {
                    Span::styled("▌ ", key_style())
                } else {
                    Span::from("  ")
                }
            };
            if f.kind == FieldKind::Area {
                let mut line = vec![mark()];
                line.extend(label(f, 0, focused));
                out.lines.push(Line::from(line));
                let text = v.as_str().unwrap_or_default();
                self.area(i, f, text, focused, area, cx, &mut out);
                continue;
            }
            let mut from = 0;
            let value = match f.kind {
                FieldKind::Text | FieldKind::Area | FieldKind::Secret => {
                    let text = v.as_str().unwrap_or_default();
                    let shown = if f.kind == FieldKind::Secret {
                        "•".repeat(text.chars().count())
                    } else {
                        text.to_owned()
                    };
                    let at = focused.then(|| cx.ui.cursor(self.id, &f.key, text));
                    let (spans, skipped) = text_field(&shown, at, width.saturating_sub(col));
                    from = skipped;
                    spans
                }
                FieldKind::Select => {
                    let popup = cx.ui.popup.as_ref();
                    if popup.is_some_and(|p| p.form == self.id && p.key == f.key) {
                        let own_line = usize::from(label_width(f) > label_w);
                        out.list = Some((out.lines.len() + own_line, f));
                    }
                    let arrow = if focused {
                        key_style().bold()
                    } else {
                        Style::new().dim()
                    };
                    vec![
                        Span::styled("‹ ", arrow),
                        Span::from(option_name(v.as_str().unwrap_or_default())),
                        Span::styled(" ›", arrow),
                    ]
                }
                FieldKind::Check => vec![check_box(v.as_bool().unwrap_or(false))],
                FieldKind::Multi => {
                    let picked = v.as_array().map_or(0, Vec::len);
                    vec![Span::from(format!("{picked} of {} ticked", f.options.len())).dim()]
                }
            };
            let click = Click::Form {
                form: self.id.to_owned(),
                target: Target::Field(i),
                text_x: area.x.saturating_add(cells(col)),
                from,
            };
            let mut line = vec![mark()];
            line.extend(label(f, label_w, focused));
            if label_width(f) > label_w {
                out.hits.push((out.lines.len(), click.clone()));
                out.lines.push(Line::from(line));
                line = vec![mark(), Span::from(" ".repeat(label_w + 2))];
            }
            line.extend(value);
            out.hits.push((out.lines.len(), click));
            out.lines.push(Line::from(line));
            if f.kind == FieldKind::Multi {
                self.options(i, f, &v, focused, width, cx, &mut out);
            }
        }
        out
    }

    /// The text of an `area`, in as many lines as it takes.
    #[allow(clippy::too_many_arguments, reason = "one per part of the field")]
    fn area(
        self,
        field: usize,
        f: &FormFieldSpec,
        text: &str,
        focused: bool,
        area: Rect,
        cx: &Ctx<'_>,
        out: &mut Fields<'_>,
    ) {
        let chars: Vec<char> = text.chars().collect();
        // The cursor may stand after the last char of a line.
        let room = usize::from(area.width).saturating_sub(MARK + 1).max(1);
        let lines = wrapped(&chars, room);
        let at = focused.then(|| cx.ui.area_cursor(self.id, &f.key, text));
        let part = |from: usize, to: usize| -> String {
            let shown = chars[from..to].iter();
            shown
                .map(|c| if c.is_control() { ' ' } else { *c })
                .collect()
        };
        for (n, &(start, end)) in lines.iter().enumerate() {
            let next = lines.get(n + 1).map_or(usize::MAX, |l| l.0);
            let mut line = vec![if focused {
                Span::styled("▌ ", key_style())
            } else {
                Span::from("  ")
            }];
            match at.filter(|at| (start..next).contains(at)) {
                Some(at) => {
                    out.at = Some(out.lines.len());
                    let after = (at + 1).min(end);
                    let under = if at < end {
                        part(at, after)
                    } else {
                        " ".to_owned()
                    };
                    line.push(Span::from(part(start, at)));
                    line.push(Span::styled(under, CURSOR));
                    line.push(Span::from(part(after, end)));
                }
                // An empty field shows too.
                None if chars.is_empty() => {
                    line.push(Span::from(" ".repeat(room)).underlined().dim());
                }
                None => line.push(Span::from(part(start, end))),
            }
            let click = Click::Form {
                form: self.id.to_owned(),
                target: Target::Field(field),
                text_x: area.x.saturating_add(cells(MARK)),
                from: start,
            };
            out.hits.push((out.lines.len(), click));
            out.lines.push(Line::from(line));
        }
    }

    /// The options of a `multi`, a line each.
    #[allow(clippy::too_many_arguments, reason = "one per part of the field")]
    fn options(
        self,
        field: usize,
        f: &FormFieldSpec,
        value: &Json,
        focused: bool,
        width: usize,
        cx: &Ctx<'_>,
        out: &mut Fields<'_>,
    ) {
        let picked = |o: &str| {
            let picked = value.as_array().into_iter().flatten();
            picked.filter_map(Json::as_str).any(|p| p == o)
        };
        let cursor = cx.ui.option(self.id, &f.key);
        for (option, o) in f.options.iter().enumerate() {
            let mut line = Line::from(vec![
                Span::from(" ".repeat(MARK + 2)),
                check_box(picked(o)),
                Span::from(format!(" {}", option_name(o))),
            ]);
            if line.width() > width {
                line = cut(&line, width);
            }
            if focused && option == cursor {
                line = line.style(CURSOR);
                out.at = Some(out.lines.len());
            }
            let click = Click::Option {
                form: self.id.to_owned(),
                field,
                option,
            };
            out.hits.push((out.lines.len(), click));
            out.lines.push(line);
        }
    }

    /// The lines under the rule, and which is the button.
    fn foot(self, width: u16, cx: &Ctx<'_>) -> (Vec<Line<'static>>, Option<usize>) {
        if let Some(progress) = cx.busy.get(self.id) {
            return (
                vec![
                    Line::from(progress.clone().yellow()),
                    Line::from("esc: hide this, the action goes on".dim()),
                ],
                None,
            );
        }
        let mut lines = Vec::new();
        if let Some(e) = cx.ui.errors.get(self.id) {
            for part in super::render::wrap2(e, usize::from(width.max(8))) {
                lines.push(Line::from(part.red()));
            }
        }
        let button = lines.len();
        let mut style = key_style().bold();
        if cx.ui.is_focused(cx.root, self.id, Target::Submit) {
            style = style.reversed();
        }
        lines.push(Line::from(vec![
            Span::styled(self.button(), style),
            Span::from("  "),
            Span::styled(SEND, key_style()),
        ]));
        lines.push(self.help(cx.ui.focused(cx.root).is_some()));
        (lines, Some(button))
    }

    fn button(self) -> String {
        format!("[ {} ]", self.submit)
    }

    /// How the form is filled in; `inside`: a field or the button has the keys.
    fn help(self, inside: bool) -> Line<'static> {
        if !inside {
            return Line::from("tab: fill in the form".dim());
        }
        let has = |kind: FieldKind| self.fields.iter().any(|f| f.kind == kind);
        let mut keys = vec![("tab", "next")];
        if has(FieldKind::Area) {
            keys.push(("enter", "new line"));
        }
        if has(FieldKind::Select) {
            keys.push(("←/→", "choose"));
        }
        if has(FieldKind::Check) || has(FieldKind::Multi) {
            keys.push(("space", "tick"));
        }
        keys.push(("esc", "leave"));
        let mut spans = Vec::new();
        for (key, what) in keys {
            spans.push(Span::styled(key, key_style()));
            spans.push(Span::from(format!(" {what}  ")).dim());
        }
        Line::from(spans)
    }

    /// The rows it takes in full, `width` cells wide.
    pub fn height(self, width: u16, cx: &Ctx<'_>) -> u16 {
        let area = Rect::new(0, 0, width, 1);
        cells(self.lines(area, true, cx).lines.len() + 1 + self.foot(width, cx).0.len())
    }

    pub fn draw(self, area: Rect, buf: &mut Buffer, cx: &Ctx<'_>, out: &mut Drawn) {
        let (mut foot, mut button) = self.foot(area.width, cx);
        // The rule and the help go first where there is no room for a field.
        let ruled = usize::from(area.height) > foot.len() + 1;
        if !ruled {
            foot.truncate(button.map_or(1, |b| b + 1));
            let over = foot.len().saturating_sub(usize::from(area.height));
            foot.drain(..over);
            button = button.map(|b| b - over);
        }
        let under = cells(foot.len()) + u16::from(ruled);
        let room = usize::from(area.height.saturating_sub(under));
        let mut body = self.lines(area, true, cx);
        if body.lines.len() > room {
            body = self.lines(area, false, cx);
        }
        let all = body.lines.len();
        let last = all.saturating_sub(room);
        let skip = if cx.ui.is_focused(cx.root, self.id, Target::Submit) {
            last
        } else {
            let at = body.at.unwrap_or(0);
            (at + 1).saturating_sub(room).min(last)
        };
        for (line, click) in body.hits {
            if (skip..skip + room).contains(&line) {
                out.hit(mouse::line(area, line - skip), click);
            }
        }
        let shown: Vec<Line> = body.lines.into_iter().skip(skip).take(room).collect();
        let foot_y = area.y + cells(shown.len());
        let fields = Rect {
            height: foot_y - area.y,
            ..area
        };
        Paragraph::new(shown).render(fields, buf);
        let mut foot_area = Rect {
            y: foot_y,
            height: area.bottom() - foot_y,
            ..area
        };
        if ruled {
            rule(skip > 0, skip < last, area.width).render(foot_area, buf);
            foot_area.y += 1;
            foot_area.height -= 1;
        }
        if let Some(b) = button {
            let r = mouse::line(foot_area, b);
            let width = r.width.min(cells(text_width(&self.button())));
            let click = Click::Form {
                form: self.id.to_owned(),
                target: Target::Submit,
                text_x: area.x,
                from: 0,
            };
            out.hit(Rect { width, ..r }, click);
        }
        Paragraph::new(foot).render(foot_area, buf);
        if let Some((line, f)) = body.list {
            let x = area.x + cells(MARK + self.label_width(area.width.into()) + 2);
            let y = area.y + cells(line.saturating_sub(skip));
            option_list(f, x, y, buf, cx, out);
        }
    }
}

fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn label_width(f: &FormFieldSpec) -> usize {
    text_width(&f.label) + usize::from(f.required)
}

/// The label, filled up to `width` and the gap before the value.
fn label(f: &FormFieldSpec, width: usize, focused: bool) -> [Span<'static>; 3] {
    let style = if focused {
        key_style().bold()
    } else {
        Style::new()
    };
    let star = if f.required { "*" } else { "" };
    let gap = width.saturating_sub(label_width(f)) + 2;
    [
        Span::styled(f.label.clone(), style),
        Span::from(star).red(),
        Span::from(" ".repeat(gap)),
    ]
}

/// The line between the fields and the button, which says where more of them are.
fn rule(above: bool, below: bool, width: u16) -> Line<'static> {
    let more = match (above, below) {
        (false, false) => "",
        (true, false) => " more ↑",
        (false, true) => " more ↓",
        (true, true) => " more ↑↓",
    };
    let line = "─".repeat(usize::from(width).saturating_sub(text_width(more)));
    Line::from(vec![
        Span::from(line).dim(),
        Span::styled(more, key_style()),
    ])
}

/// The options of a `select`, under its line, or above it at the bottom of the screen.
fn option_list(f: &FormFieldSpec, x: u16, y: u16, buf: &mut Buffer, cx: &Ctx<'_>, out: &mut Drawn) {
    let Some(popup) = &cx.ui.popup else { return };
    let names: Vec<String> = f.options.iter().map(|o| option_name(o)).collect();
    let width = names.iter().map(|o| text_width(o)).max().unwrap_or(4) + 4;
    let height = cells(names.len() + 2);
    let screen = *buf.area();
    let y = if y + 1 + height > screen.bottom() && y >= screen.y + height {
        y - height
    } else {
        y + 1
    };
    let area = Rect::new(x, y, cells(width), height).intersection(screen);
    Clear.render(area, buf);
    let block = Block::bordered().border_style(key_style());
    let inner = block.inner(area);
    block.render(area, buf);
    out.hit(area, Click::Nothing);
    for (y, i) in (list_skip(Some(popup.cursor), inner)..names.len()).enumerate() {
        out.hit(mouse::line(inner, y), Click::Pick(i));
    }
    let items = names.into_iter().map(ListItem::new).collect();
    scrolled_list(items, Some(popup.cursor), inner, buf);
}
