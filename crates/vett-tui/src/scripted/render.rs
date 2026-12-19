//! Draws a [`TuiWidget`] tree with ratatui, in the TUI's theme.

use std::collections::BTreeMap;

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span as RSpan, Text};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, LineGauge, List, ListItem as RItem, Paragraph, Row as RRow, Table,
    Widget, Wrap,
};
use serde_json::{Map, Value as Json};
use vett_protocol::{Column, Value, ValueKind};
use vett_view::{KeyHelp, ViewModel};

use super::form::{FormUi, Target, field_value};
use super::widget::{Dir, FieldKind, FormFieldSpec, ListItem, Size, Tone, TreeNode, TuiWidget};
use crate::theme::{KEY, badge_style, tone_style};

/// What a tree is drawn from besides itself.
pub struct Ctx<'a> {
    pub model: &'a ViewModel<'a>,
    pub keys: &'a [KeyHelp],
    /// Form values by form id.
    pub values: &'a BTreeMap<String, Map<String, Json>>,
    pub ui: &'a FormUi,
    /// The whole tree (form focus is indexed over it).
    pub root: &'a TuiWidget,
    pub now: jiff::Timestamp,
}

/// What drawing learnt.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Drawn {
    /// Rows of the first table's body, for the view's window height.
    pub table_height: Option<u16>,
}

const SELECTED: &str = "● ";
const UNSELECTED: &str = "  ";
const CURSOR: Style = Style::new().add_modifier(Modifier::REVERSED);

/// Draws `w` into `area`.
#[allow(clippy::too_many_lines, reason = "one arm per widget")]
pub fn render(w: &TuiWidget, area: Rect, buf: &mut Buffer, cx: &Ctx<'_>, out: &mut Drawn) {
    if area.is_empty() {
        return;
    }
    match w {
        TuiWidget::Col {
            children,
            sizes,
            gap,
        } => layout(
            Direction::Vertical,
            children,
            sizes.as_deref(),
            *gap,
            area,
            buf,
            cx,
            out,
        ),
        TuiWidget::Row {
            children,
            sizes,
            gap,
        } => layout(
            Direction::Horizontal,
            children,
            sizes.as_deref(),
            *gap,
            area,
            buf,
            cx,
            out,
        ),
        TuiWidget::Block {
            child,
            title,
            border,
            tone,
        } => {
            let mut b = Block::new().border_style(tone_style(*tone));
            if *border {
                b = b.borders(Borders::ALL);
            }
            if let Some(t) = title {
                b = b.title(RSpan::styled(format!(" {t} "), tone_style(*tone).bold()));
            }
            let inner = b.inner(area);
            b.render(area, buf);
            render(&child.0, inner, buf, cx, out);
        }
        TuiWidget::Split { dir, ratio, a, b } => {
            let pct = (ratio.clamp(0.0, 1.0) * 100.0).round();
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to 0..=100"
            )]
            let pct = pct as u16;
            let d = match dir {
                Dir::H => Direction::Horizontal,
                Dir::V => Direction::Vertical,
            };
            let [ra, rb] = Layout::new(
                d,
                [
                    Constraint::Percentage(pct),
                    Constraint::Percentage(100 - pct),
                ],
            )
            .areas(area);
            render(&a.0, ra, buf, cx, out);
            render(&b.0, rb, buf, cx, out);
        }
        TuiWidget::Table {
            columns,
            show_tags,
            empty,
        } => table(
            columns.as_deref(),
            show_tags.unwrap_or(true),
            empty.as_deref(),
            area,
            buf,
            cx,
            out,
        ),
        TuiWidget::List { items, cursor } => list(items, *cursor, area, buf),
        TuiWidget::Text {
            text,
            tone,
            bold,
            dim,
            wrap,
        } => {
            let mut style = tone_style(*tone);
            if *bold {
                style = style.bold();
            }
            if *dim {
                style = style.dim();
            }
            let mut p = Paragraph::new(Text::styled(text.clone(), style));
            if wrap.unwrap_or(true) {
                p = p.wrap(Wrap { trim: false });
            }
            p.render(area, buf);
        }
        TuiWidget::Spans { spans } => {
            let line: Line = spans
                .iter()
                .map(|s| {
                    let mut st = tone_style(s.tone);
                    if s.bold {
                        st = st.bold();
                    }
                    if s.dim {
                        st = st.dim();
                    }
                    RSpan::styled(s.text.clone(), st)
                })
                .collect::<Vec<_>>()
                .into();
            line.render(area, buf);
        }
        TuiWidget::Markdown { text } => Paragraph::new(markdown(text))
            .wrap(Wrap { trim: false })
            .render(area, buf),
        TuiWidget::Badge { text, tone } => {
            Line::from(RSpan::styled(format!(" {text} "), badge_style(*tone))).render(area, buf);
        }
        TuiWidget::Kv { pairs } => {
            let w = pairs
                .iter()
                .map(|p| p.key.chars().count())
                .max()
                .unwrap_or(0);
            let lines: Vec<Line> = pairs
                .iter()
                .map(|p| {
                    Line::from(vec![
                        RSpan::from(format!("{:<w$}  ", p.key)).dim(),
                        RSpan::styled(p.value.clone(), tone_style(p.tone)),
                    ])
                })
                .collect();
            Paragraph::new(lines).render(area, buf);
        }
        TuiWidget::Progress { value, label } => {
            let mut g = LineGauge::default()
                .ratio(value.clamp(0.0, 1.0))
                .filled_style(Style::new().green());
            g = g.label(
                label
                    .clone()
                    .unwrap_or_else(|| format!("{:.0}%", value.clamp(0.0, 1.0) * 100.0)),
            );
            g.render(area, buf);
        }
        TuiWidget::Tree { nodes, cursor } => {
            let mut lines = Vec::new();
            let roots: Vec<&TreeNode> = nodes.iter().collect();
            tree_lines(&roots, "", &mut lines);
            let items: Vec<RItem> = lines.into_iter().map(RItem::new).collect();
            scrolled_list(items, cursor.and_then(|c| c.checked_sub(1)), area, buf);
        }
        TuiWidget::Form { id, fields, submit } => form(id, fields, &submit.label, area, buf, cx),
        TuiWidget::Hints {} => hints(cx.keys).render(area, buf),
        TuiWidget::Empty { text } => Paragraph::new(text.clone().dim())
            .centered()
            .render(area, buf),
    }
}

#[allow(clippy::too_many_arguments, reason = "one layout call")]
fn layout(
    dir: Direction,
    children: &[super::widget::Node],
    sizes: Option<&[Size]>,
    gap: Option<u16>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    let constraints: Vec<Constraint> = (0..children.len())
        .map(|i| match sizes.and_then(|s| s.get(i)) {
            Some(Size::Fill(n)) => Constraint::Fill(*n),
            Some(Size::Len(n)) => Constraint::Length(*n),
            Some(Size::Pct(n)) => Constraint::Percentage(*n),
            None => Constraint::Fill(1),
        })
        .collect();
    let areas = Layout::new(dir, constraints)
        .spacing(gap.unwrap_or(0))
        .split(area);
    for (c, a) in children.iter().zip(areas.iter()) {
        render(&c.0, *a, buf, cx, out);
    }
}

/// `450ms`, `3.2s`, `4m 05s`, `2h 10m`, `3d 4h`.
pub fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match ms {
        0..1_000 => format!("{ms}ms"),
        1_000..60_000 => format!("{}.{}s", s, (ms % 1000) / 100),
        60_000..3_600_000 => format!("{}m {:02}s", s / 60, s % 60),
        3_600_000..86_400_000 => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
        _ => format!("{}d {}h", s / 86_400, (s % 86_400) / 3600),
    }
}

/// A cell as plain text.
pub fn value_text(v: &Value, now: jiff::Timestamp) -> String {
    match v {
        Value::Bool(b) => if *b { "yes" } else { "no" }.to_owned(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::String(s) => s.clone(),
        Value::Timestamp(t) => vett_view::format_age(*t, now),
        Value::DurationMs(ms) => duration(*ms),
        Value::List(items) => items
            .iter()
            .map(|i| value_text(i, now))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Map(m) => m
            .iter()
            .map(|(k, v)| format!("{k}={}", value_text(v, now)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Link { label, .. } => label.clone(),
        Value::Badge { text, .. } => text.clone(),
        _ => String::new(),
    }
}

/// A cell, styled: badges in their tone, links underlined.
pub fn value_span(v: &Value, now: jiff::Timestamp) -> RSpan<'static> {
    match v {
        Value::Badge { text, tone } => {
            RSpan::styled(format!(" {text} "), badge_style(Tone::from_wire(*tone)))
        }
        Value::Link { label, .. } => RSpan::from(label.clone()).underlined(),
        Value::Null => RSpan::from(""),
        _ => RSpan::from(value_text(v, now)),
    }
}

#[allow(clippy::too_many_lines, reason = "header, rows and tags in one place")]
fn table(
    keys: Option<&[String]>,
    show_tags: bool,
    empty: Option<&str>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    let m = cx.model;
    let mut area = area;
    if let Some(e) = m.error {
        Line::from(format!("error: {}", e.message).red()).render(area, buf);
        area = Rect {
            y: area.y + 1,
            height: area.height.saturating_sub(1),
            ..area
        };
    }
    let cols: Vec<Column> = match keys {
        None => m.columns.to_vec(),
        Some(keys) => keys
            .iter()
            .map(|k| {
                m.columns
                    .iter()
                    .find(|c| &c.key == k)
                    .cloned()
                    .unwrap_or(Column {
                        key: k.clone(),
                        title: k.clone(),
                        kind: ValueKind::Other,
                        sortable: false,
                        width: None,
                    })
            })
            .collect(),
    };
    if out.table_height.is_none() {
        out.table_height = Some(area.height.saturating_sub(1).max(1));
    }
    if m.rows.is_empty() {
        let [head, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let _ = head;
        Paragraph::new(empty.unwrap_or("nothing here").dim())
            .centered()
            .render(body, buf);
        return;
    }
    let tags = show_tags && m.rows.iter().any(|r| r.tag.is_some());
    let mut widths = vec![Constraint::Length(2)];
    widths.extend(cols.iter().map(|c| match c.width {
        Some(w) => Constraint::Length(w),
        None => Constraint::Fill(1),
    }));
    let mut header: Vec<Cell> = vec![Cell::from("")];
    header.extend(cols.iter().map(|c| Cell::from(c.title.clone())));
    if tags {
        let w = m
            .rows
            .iter()
            .filter_map(|r| r.tag.as_ref())
            .map(|t| t.label.chars().count() + 2)
            .max()
            .unwrap_or(0);
        widths.push(Constraint::Length(u16::try_from(w).unwrap_or(u16::MAX)));
        header.push(Cell::from(""));
    }
    let cursor = m.cursor_in_rows();
    let rows: Vec<RRow> = m
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mark = if m.selected.contains(&r.id) {
                SELECTED
            } else {
                UNSELECTED
            };
            let mut cells = vec![Cell::from(RSpan::from(mark).green())];
            cells.extend(cols.iter().map(|c| {
                Cell::from(
                    r.cells
                        .get(&c.key)
                        .map_or_else(|| RSpan::from(""), |v| value_span(v, cx.now)),
                )
            }));
            if tags {
                cells.push(Cell::from(r.tag.as_ref().map_or_else(
                    || RSpan::from(""),
                    |t| {
                        RSpan::styled(
                            format!(" {} ", t.label),
                            badge_style(Tone::from_wire(t.tone)),
                        )
                    },
                )));
            }
            let row = RRow::new(cells);
            if Some(i) == cursor {
                row.style(CURSOR)
            } else {
                row
            }
        })
        .collect();
    Table::new(rows, widths)
        .header(RRow::new(header).style(Style::new().bold()))
        .column_spacing(1)
        .render(area, buf);
}

fn list(items: &[ListItem], cursor: Option<usize>, area: Rect, buf: &mut Buffer) {
    let items: Vec<RItem> = items
        .iter()
        .map(|it| {
            let mut spans = vec![RSpan::styled(it.text.clone(), tone_style(it.tone))];
            if let Some(b) = &it.badge {
                spans.push(RSpan::from(" "));
                spans.push(RSpan::styled(format!(" {b} "), badge_style(it.tone)));
            }
            RItem::new(Line::from(spans))
        })
        .collect();
    scrolled_list(items, cursor.and_then(|c| c.checked_sub(1)), area, buf);
}

fn scrolled_list(items: Vec<RItem<'_>>, cursor: Option<usize>, area: Rect, buf: &mut Buffer) {
    let h = usize::from(area.height);
    let skip = cursor.map_or(0, |c| (c + 1).saturating_sub(h));
    let items: Vec<RItem> = items
        .into_iter()
        .enumerate()
        .skip(skip)
        .map(|(i, it)| {
            if Some(i) == cursor {
                it.style(CURSOR)
            } else {
                it
            }
        })
        .collect();
    Widget::render(List::new(items), area, buf);
}

fn tree_lines(nodes: &[&TreeNode], prefix: &str, out: &mut Vec<Line<'static>>) {
    let len = nodes.len();
    for (i, n) in nodes.iter().enumerate() {
        let last = i + 1 == len;
        let branch = if last { "└─ " } else { "├─ " };
        out.push(Line::from(vec![
            RSpan::from(format!("{prefix}{branch}")).dim(),
            RSpan::styled(n.text.clone(), tone_style(n.tone)),
        ]));
        let next = format!("{prefix}{}", if last { "   " } else { "│  " });
        let kids: Vec<&TreeNode> = n.children.iter().map(|c| &c.0).collect();
        tree_lines(&kids, &next, out);
    }
}

/// Minimal markdown: headings, bullets, code fences and `**bold**`/`` `code` `` inline.
pub fn markdown(src: &str) -> Text<'static> {
    let mut lines = Vec::new();
    let mut fenced = false;
    for raw in src.lines() {
        if raw.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            lines.push(Line::from(RSpan::from(raw.to_owned()).dim()));
            continue;
        }
        let t = raw.trim_start();
        if let Some(h) = t
            .strip_prefix("# ")
            .or_else(|| t.strip_prefix("## "))
            .or_else(|| t.strip_prefix("### "))
        {
            lines.push(Line::from(RSpan::from(h.to_owned()).bold().underlined()));
        } else if let Some(b) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            let mut spans = vec![RSpan::from("• ")];
            spans.extend(inline(b));
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::from(inline(raw)));
        }
    }
    Text::from(lines)
}

fn inline(s: &str) -> Vec<RSpan<'static>> {
    let mut out = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        let bold = rest.find("**");
        let code = rest.find('`');
        let (at, marker) = match (bold, code) {
            (Some(b), Some(c)) if c < b => (c, "`"),
            (Some(b), _) => (b, "**"),
            (None, Some(c)) => (c, "`"),
            (None, None) => break,
        };
        let after = &rest[at + marker.len()..];
        let Some(end) = after.find(marker) else { break };
        if at > 0 {
            out.push(RSpan::from(rest[..at].to_owned()));
        }
        let inner = after[..end].to_owned();
        out.push(if marker == "`" {
            RSpan::styled(inner, KEY)
        } else {
            RSpan::from(inner).bold()
        });
        rest = &after[end + marker.len()..];
    }
    if !rest.is_empty() {
        out.push(RSpan::from(rest.to_owned()));
    }
    out
}

/// One line of `key help` pairs; keys with the same help share it (`k/up up`).
pub fn hints(keys: &[KeyHelp]) -> Line<'static> {
    let mut groups: Vec<(Vec<&str>, &str)> = Vec::new();
    for k in keys {
        match groups.last_mut() {
            Some((ks, help)) if *help == k.help && !k.help.is_empty() => ks.push(&k.key),
            _ => groups.push((vec![&k.key], &k.help)),
        }
    }
    let mut spans = Vec::new();
    for (ks, help) in groups {
        if !spans.is_empty() {
            spans.push(RSpan::from("  "));
        }
        spans.push(RSpan::styled(ks.join("/"), KEY));
        if !help.is_empty() {
            spans.push(RSpan::from(format!(" {help}")).dim());
        }
    }
    Line::from(spans)
}

#[allow(clippy::too_many_lines, reason = "one arm per field kind")]
fn form(
    id: &str,
    fields: &[FormFieldSpec],
    submit: &str,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
) {
    let empty = Map::new();
    let values = cx.values.get(id).unwrap_or(&empty);
    let w = fields
        .iter()
        .map(|f| f.label.chars().count() + usize::from(f.required))
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();
    let mut popup_at: Option<(u16, &FormFieldSpec)> = None;
    for (i, f) in fields.iter().enumerate() {
        let focused = cx.ui.is_focused(cx.root, id, Target::Field(i));
        let label = format!("{}{}", f.label, if f.required { "*" } else { "" });
        let mut label = RSpan::from(format!("{label:<w$}  "));
        if focused {
            label = label.bold().fg(ratatui::style::Color::Cyan);
        }
        let v = field_value(values, f);
        let mut line = vec![label];
        match f.kind {
            FieldKind::Text | FieldKind::Secret => {
                let text = v.as_str().unwrap_or_default();
                let shown: String = if f.kind == FieldKind::Secret {
                    "•".repeat(text.chars().count())
                } else {
                    text.to_owned()
                };
                if focused {
                    let at = cx.ui.cursor(id, &f.key, text);
                    let before: String = shown.chars().take(at).collect();
                    let under: String = shown.chars().nth(at).map_or(" ".into(), String::from);
                    let after: String = shown.chars().skip(at + 1).collect();
                    line.push(RSpan::from(before));
                    line.push(RSpan::styled(under, CURSOR));
                    line.push(RSpan::from(after));
                } else {
                    line.push(RSpan::from(shown).underlined());
                }
            }
            FieldKind::Select => {
                let s = v.as_str().unwrap_or_default().to_owned();
                line.push(RSpan::from(format!("‹ {s} ›")));
                if cx
                    .ui
                    .popup
                    .as_ref()
                    .is_some_and(|p| p.form == id && p.key == f.key)
                {
                    popup_at = Some((u16::try_from(lines.len()).unwrap_or(u16::MAX), f));
                }
            }
            FieldKind::Check => {
                let on = v.as_bool().unwrap_or(false);
                line.push(RSpan::from(if on { "[x]" } else { "[ ]" }));
            }
            FieldKind::Multi => {
                lines.push(Line::from(line));
                let picked: Vec<&str> = v
                    .as_array()
                    .map(|a| a.iter().filter_map(Json::as_str).collect())
                    .unwrap_or_default();
                let oc = cx.ui.option(id, &f.key);
                for (j, o) in f.options.iter().enumerate() {
                    let mark = if picked.contains(&o.as_str()) {
                        "[x]"
                    } else {
                        "[ ]"
                    };
                    let mut s = RSpan::from(format!("{:w$}  {mark} {o}", ""));
                    if focused && j == oc {
                        s = s.style(CURSOR);
                    }
                    lines.push(Line::from(s));
                }
                continue;
            }
        }
        lines.push(Line::from(line));
    }
    lines.push(Line::default());
    let mut button = RSpan::from(format!("[ {submit} ]")).bold();
    if cx.ui.is_focused(cx.root, id, Target::Submit) {
        button = button.style(CURSOR.bold());
    }
    lines.push(Line::from(button));
    if let Some(e) = cx.ui.errors.get(id) {
        lines.push(Line::from(e.clone().red()));
    }
    Paragraph::new(lines).render(area, buf);
    if let (Some((y, f)), Some(p)) = (popup_at, &cx.ui.popup) {
        let width = f
            .options
            .iter()
            .map(|o| o.chars().count())
            .max()
            .unwrap_or(4)
            + 4;
        let x = area.x + u16::try_from(w + 2).unwrap_or(0);
        let r = Rect::new(
            x,
            area.y + y + 1,
            u16::try_from(width).unwrap_or(u16::MAX),
            u16::try_from(f.options.len() + 2).unwrap_or(u16::MAX),
        )
        .intersection(*buf.area());
        Clear.render(r, buf);
        let items: Vec<RItem> = f.options.iter().map(|o| RItem::new(o.clone())).collect();
        let inner = Block::bordered().inner(r);
        Block::bordered().render(r, buf);
        scrolled_list(items, Some(p.cursor), inner, buf);
    }
}
