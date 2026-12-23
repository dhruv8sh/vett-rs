//! Draws a [`TuiWidget`] tree with ratatui, in the TUI's theme.

use std::collections::BTreeMap;

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span as RSpan, Text};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, LineGauge, List, ListItem as RItem, Paragraph, Row as RRow,
    Scrollbar, ScrollbarOrientation, ScrollbarState, Table, Widget, Wrap,
};
use serde_json::{Map, Value as Json};
use vett_api::drawing::Picture;
use vett_protocol::{Column, Value, ValueKind};
use vett_view::{Components, KeyHelp, Place, Scope, ViewModel};

use super::form::{FormUi, Target, field_value};
use super::mouse::{Click, Hit};
use super::widget::{
    Align, Dir, FieldKind, FormFieldSpec, ListItem, Node, Page, Pair, Side, Size, Tone, TreeNode,
    TuiWidget, selected_page,
};
use crate::theme::{badge_style, key_style, tone_style};

/// What a tree is drawn from besides itself.
pub struct Ctx<'a> {
    pub model: &'a ViewModel<'a>,
    pub keys: &'a [KeyHelp],
    /// Form values by form id.
    pub values: &'a BTreeMap<String, Map<String, Json>>,
    pub ui: &'a FormUi,
    /// The whole tree (form focus is indexed over it).
    pub root: &'a TuiWidget,
    /// Forms whose action runs, and what to say in place of their button.
    pub busy: &'a BTreeMap<String, String>,
    pub now: jiff::Timestamp,
    /// What the packages draw themselves, and the page shown.
    pub components: Option<(&'a Components, &'a str)>,
    /// The component the keyboard goes to.
    pub component: Option<&'a str>,
}

/// What drawing learnt.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Drawn {
    /// Rows of the first table's body, for the view's window height.
    pub table_height: Option<u16>,
    /// The area the tab's view drew in.
    pub body: Rect,
    /// What can be clicked, in drawing order: the last one at a point is on top.
    pub hits: Vec<Hit>,
    /// Texts drawn that may scroll.
    scrolls: usize,
}

impl Drawn {
    pub fn hit(&mut self, area: Rect, click: Click) {
        if !area.is_empty() {
            self.hits.push(Hit { area, click });
        }
    }
}

/// `text`, or "loading…" while the tab's data has not arrived: an empty state is only
/// true once it has.
fn loading_or<'t>(cx: &Ctx<'_>, text: &'t str) -> &'t str {
    if cx.model.loading { LOADING } else { text }
}

const LOADING: &str = "loading…";
// ASCII boxes: every terminal font has them, unlike `☑`/`☐`.
const CHECKED: &str = "[x]";
const UNCHECKED: &str = "[ ]";

/// A check box: a green `[x]`, or a plain `[ ]` (never dimmed, so it stays visible).
fn check_box(on: bool) -> RSpan<'static> {
    if on {
        RSpan::from(CHECKED).green().bold()
    } else {
        RSpan::from(UNCHECKED)
    }
}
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
            for (side, area) in [(&a.0, ra), (&b.0, rb)] {
                let before = out.hits.len();
                render(side, area, buf, cx, out);
                // Over a pane of its own the wheel never moves the table beside it: anywhere
                // there it scrolls the pane's first text that has more to show.
                if !side.has_table() {
                    let scrolls = |h: &&Hit| matches!(h.click, Click::Scroll { .. });
                    let first = out.hits[before..].iter().find(scrolls);
                    let click = first.map_or(
                        Click::Scroll {
                            key: String::new(),
                            at: 0,
                            max: 0,
                        },
                        |h| h.click.clone(),
                    );
                    out.hits.insert(before, Hit { area, click });
                }
            }
        }
        TuiWidget::Table {
            columns,
            show_tags,
            empty,
            lines,
            align,
            tint,
        } => table(
            columns.as_deref(),
            TableLook {
                tags: show_tags.unwrap_or(true),
                lines: lines.unwrap_or(true),
                align: align.unwrap_or_default(),
                tint: tint.unwrap_or(true),
            },
            empty.as_deref(),
            area,
            buf,
            cx,
            out,
        ),
        TuiWidget::List { items, cursor } => list(items, *cursor, area, buf, out),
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
        TuiWidget::Markdown { text } => {
            let text = markdown(text);
            if overflows(&text, area) {
                scroll(w, None, area, buf, cx, out);
            } else {
                let p = Paragraph::new(text).wrap(Wrap { trim: false });
                p.render(area, buf);
            }
        }
        TuiWidget::Badge { text, tone } => {
            Line::from(RSpan::styled(format!(" {text} "), badge_style(*tone))).render(area, buf);
        }
        TuiWidget::Kv { pairs } if area.height >= SCROLLS && pairs.len() > area.height.into() => {
            scroll(w, None, area, buf, cx, out);
        }
        TuiWidget::Kv { pairs } => kv(pairs, area, buf),
        TuiWidget::Progress { value, label } => {
            let mut g = LineGauge::default()
                .ratio(value.clamp(0.0, 1.0))
                .filled_style(Style::new().green().on_green())
                .unfilled_style(Style::new().black());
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
        TuiWidget::Form { id, fields, submit } => {
            form(id, fields, &submit.label, area, buf, cx, out);
        }
        TuiWidget::Hints { scope } => {
            let line = hints_scoped(cx.keys, *scope, cx.model.title, area.width);
            super::mouse::keys(&line, area, Click::Key, &mut out.hits);
            line.render(area, buf);
        }
        TuiWidget::Component { id, height, .. } => {
            let mut area = area;
            area.height = height.map_or(area.height, |h| h.min(area.height));
            component(id, area, buf, cx, out);
        }
        TuiWidget::Canvas { ops, .. } => {
            out.hit(
                area,
                Click::Canvas {
                    x: area.x,
                    y: area.y,
                },
            );
            super::canvas::draw(ops, area, buf);
        }
        TuiWidget::Empty { text } => Paragraph::new(loading_or(cx, text).to_owned().dim())
            .centered()
            .render(area, buf),
        TuiWidget::Grid {
            children,
            columns,
            gap,
            row_height,
        } => grid(children, *columns, *gap, *row_height, area, buf, cx, out),
        TuiWidget::Tabs {
            pages,
            selected,
            select,
        } => {
            let key = select.as_ref().map(|s| s.state_key.as_str());
            tabs(pages, *selected, key, area, buf, cx, out);
        }
        TuiWidget::Scroll {
            child,
            offset,
            max_height,
        } => {
            let area = Rect {
                height: max_height.map_or(area.height, |m| m.min(area.height)),
                ..area
            };
            scroll(&child.0, *offset, area, buf, cx, out);
        }
        TuiWidget::Card {
            title,
            value,
            subtitle,
            tone,
            child,
        } => {
            let b = Block::bordered()
                .border_style(tone_style(*tone))
                .title(RSpan::styled(
                    format!(" {title} "),
                    tone_style(*tone).bold(),
                ));
            let inner = b.inner(area);
            b.render(area, buf);
            let [v, sub, rest] = Layout::vertical([
                Constraint::Length(u16::from(value.is_some())),
                Constraint::Length(u16::from(subtitle.is_some())),
                Constraint::Fill(1),
            ])
            .areas(inner);
            if let Some(t) = value {
                Line::from(RSpan::styled(t.clone(), tone_style(*tone).bold())).render(v, buf);
            }
            if let Some(t) = subtitle {
                Line::from(RSpan::from(t.clone()).dim()).render(sub, buf);
            }
            if let Some(c) = child {
                render(&c.0, rest, buf, cx, out);
            }
        }
        TuiWidget::Sidebar {
            side,
            main,
            width,
            position,
        } => {
            let w = Constraint::Length(width.unwrap_or(SIDEBAR_WIDTH));
            if position.unwrap_or_default() == Side::Left {
                let [s, m] = Layout::horizontal([w, Constraint::Fill(1)]).areas(area);
                render(&side.0, s, buf, cx, out);
                render(&main.0, m, buf, cx, out);
            } else {
                let [m, s] = Layout::horizontal([Constraint::Fill(1), w]).areas(area);
                render(&main.0, m, buf, cx, out);
                render(&side.0, s, buf, cx, out);
            }
        }
        TuiWidget::Overlay {
            child,
            top,
            width,
            height,
            title,
        } => {
            render(&child.0, area, buf, cx, out);
            let r = centred(area, width.unwrap_or(60), height.unwrap_or(50));
            Clear.render(r, buf);
            let mut b = Block::bordered().border_style(Style::new().bold());
            if let Some(t) = title {
                b = b.title(RSpan::from(format!(" {t} ")).bold());
            }
            let inner = b.inner(r);
            b.render(r, buf);
            // Beside the panel: close it.
            out.hit(area, Click::Key("esc".into()));
            out.hit(r, Click::Nothing);
            render(&top.0, inner, buf, cx, out);
        }
        // Space is all it is; `col`/`row` read its `size`.
        TuiWidget::Spacer { .. } => {}
    }
}

/// A sidebar's width when the view gives none.
pub const SIDEBAR_WIDTH: u16 = 24;

/// What a table column wants: the width its view asks for, and the width of its widest text.
#[derive(Debug, Clone, Copy)]
struct Want {
    asked: Option<u16>,
    content: u16,
}

/// The column widths for `room` cells (gaps between columns already taken off).
///
/// The asked widths are used, and the other columns share what is left equally, while that
/// cuts none of their texts. Otherwise columns get no more than they show: the ones needing
/// little keep all of it, and the long ones split the rest, so a narrow terminal cuts names
/// and paths rather than every column.
fn fit(wants: &[Want], room: u16) -> Vec<u16> {
    let room = usize::from(room);
    let fixed: usize = wants.iter().filter_map(|w| w.asked).map(usize::from).sum();
    let fills = wants.iter().filter(|w| w.asked.is_none()).count();
    if fills > 0 && fixed < room {
        let share = (room - fixed) / fills;
        if wants
            .iter()
            .all(|w| w.asked.is_some() || usize::from(w.content) <= share)
        {
            let mut rest = (room - fixed) % fills;
            return wants
                .iter()
                .map(|w| {
                    w.asked.unwrap_or_else(|| {
                        let extra = usize::from(rest > 0);
                        rest -= extra;
                        u16::try_from(share + extra).unwrap_or(u16::MAX)
                    })
                })
                .collect();
        }
    }
    let need: Vec<usize> = wants
        .iter()
        .map(|w| usize::from(w.asked.map_or(w.content, |a| a.min(w.content))).max(1))
        .collect();
    let mut order: Vec<usize> = (0..need.len()).collect();
    order.sort_by_key(|&i| need[i]);
    let mut widths = vec![0; need.len()];
    let mut left = room;
    for (done, &i) in order.iter().enumerate() {
        widths[i] = need[i].min(left / (need.len() - done));
        left -= widths[i];
    }
    // Spare cells go to the columns that fill, else to the last.
    if left > 0 && !widths.is_empty() {
        let mut to: Vec<usize> = (0..widths.len())
            .filter(|&i| wants[i].asked.is_none())
            .collect();
        if to.is_empty() {
            to.push(widths.len() - 1);
        }
        for (k, &i) in to.iter().enumerate() {
            widths[i] += left / to.len() + usize::from(k < left % to.len());
        }
    }
    widths
        .into_iter()
        .map(|w| u16::try_from(w).unwrap_or(u16::MAX))
        .collect()
}

/// The most rows a `scroll` lays its child out in.
const SCROLL_ROWS: u16 = 1024;

/// `pct_w`% by `pct_h`% of `area`, centred.
pub fn centred(area: Rect, pct_w: u16, pct_h: u16) -> Rect {
    let w = area.width * pct_w.clamp(1, 100) / 100;
    let h = area.height * pct_h.clamp(1, 100) / 100;
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w.max(1),
        h.max(1),
    )
}

#[allow(clippy::too_many_arguments, reason = "one layout call")]
fn grid(
    children: &[Node],
    columns: u16,
    gap: Option<u16>,
    row_height: Option<u16>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    let cols = usize::from(columns.max(1));
    let rows = children.len().div_ceil(cols);
    if rows == 0 {
        return;
    }
    let gap = gap.unwrap_or(1);
    let heights = (0..rows).map(|_| row_height.map_or(Constraint::Fill(1), Constraint::Length));
    let lines = Layout::vertical(heights).spacing(gap).split(area);
    for (r, line) in children.chunks(cols).zip(lines.iter()) {
        let cells = Layout::horizontal((0..cols).map(|_| Constraint::Fill(1)))
            .spacing(gap)
            .split(*line);
        for (c, a) in r.iter().zip(cells.iter()) {
            render(&c.0, *a, buf, cx, out);
        }
    }
}

fn tabs(
    pages: &[Page],
    selected: u16,
    state_key: Option<&str>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    let shown = selected_page(pages, selected);
    let [bar, body] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
    let mut spans = Vec::new();
    let end = |spans: &[RSpan<'_>]| {
        let w: usize = spans.iter().map(RSpan::width).sum();
        bar.x.saturating_add(u16::try_from(w).unwrap_or(u16::MAX))
    };
    for (i, p) in pages.iter().enumerate() {
        if i > 0 {
            spans.push(RSpan::from(" │ ").dim());
        }
        let from = end(&spans);
        let on = shown.is_some_and(|s| std::ptr::eq(s, p));
        let st = if on {
            tone_style(p.tone).bold().add_modifier(Modifier::REVERSED)
        } else {
            tone_style(p.tone).dim()
        };
        spans.push(RSpan::styled(format!(" {} ", p.title), st));
        if let Some(b) = &p.badge {
            spans.push(RSpan::styled(format!(" {b} "), badge_style(p.tone)));
        }
        if let Some(k) = state_key {
            let title = Rect::new(from, bar.y, end(&spans) - from, 1);
            out.hit(
                title.intersection(bar),
                Click::Page {
                    state_key: k.to_owned(),
                    index: i + 1,
                },
            );
        }
    }
    Line::from(spans).render(bar, buf);
    if let Some(p) = shown {
        render(&p.child.0, body, buf, cx, out);
    }
}

/// Text in fewer rows than this is a line or two of a layout, cut rather than scrolled.
const SCROLLS: u16 = 3;

/// Whether wrapped `text` may need more rows than `area` has. It may say so for text that
/// just fits (words wrap early): then [`scroll`] finds nothing to scroll.
fn overflows(text: &Text<'_>, area: Rect) -> bool {
    let width = usize::from(area.width).max(1);
    let rows = |l: &Line| match l.width() {
        w if w <= width => 1,
        w => 2 * w.div_ceil(width),
    };
    area.height >= SCROLLS && text.lines.iter().map(rows).sum::<usize>() > usize::from(area.height)
}

/// Draws `child` from the row the person scrolled to, else from `offset`.
fn scroll(
    child: &TuiWidget,
    offset: Option<u16>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    // Another row's text is another one, and starts at its top.
    let row = cx.model.focused.map_or("", |r| r.id.0.as_str());
    let key = format!("{row}#{}", out.scrolls);
    out.scrolls += 1;
    let width = area.width.saturating_sub(1).max(1);
    let mut tmp = Buffer::empty(Rect::new(0, 0, width, SCROLL_ROWS));
    let table = out.table_height;
    let before = out.hits.len();
    render(child, tmp.area, &mut tmp, cx, out);
    if table.is_none() && out.table_height.is_some() {
        out.table_height = Some(area.height.saturating_sub(1).max(1));
    }
    let blank = |y: u16| (0..width).all(|x| tmp[(x, y)] == ratatui::buffer::Cell::default());
    let content = (0..SCROLL_ROWS)
        .rev()
        .find(|y| !blank(*y))
        .map_or(0, |y| y + 1);
    let max = content.saturating_sub(area.height);
    let scrolled = cx.ui.scrolls.get(&key).copied();
    let offset = scrolled.or(offset).unwrap_or(0).min(max);
    for y in 0..area.height.min(content.saturating_sub(offset)) {
        for x in 0..width.min(area.width) {
            buf[(area.x + x, area.y + y)] = tmp[(x, y + offset)].clone();
        }
    }
    // The child was drawn elsewhere: move its clicks to where its rows ended up.
    let of_child = out.hits.split_off(before);
    if max > 0 {
        let at = offset;
        out.hit(area, Click::Scroll { key, at, max });
    }
    for mut h in of_child {
        let top = h.area.y.max(offset);
        let bottom = h.area.bottom().min(offset.saturating_add(area.height));
        h.area = Rect::new(
            area.x + h.area.x,
            area.y + top - offset,
            h.area.width,
            bottom.saturating_sub(top),
        )
        .intersection(area);
        out.hit(h.area, h.click);
    }
    if content > area.height {
        let mut state = ScrollbarState::new(usize::from(content - area.height))
            .position(usize::from(offset))
            .viewport_content_length(usize::from(area.height));
        ratatui::widgets::StatefulWidget::render(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None),
            area,
            buf,
            &mut state,
        );
    }
}

#[allow(clippy::too_many_arguments, reason = "one layout call")]
fn layout(
    dir: Direction,
    children: &[Node],
    sizes: Option<&[Size]>,
    gap: Option<u16>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    if dir == Direction::Horizontal
        && sizes.is_none()
        && !children.is_empty()
        && children.iter().all(|c| short(&c.0))
    {
        short_row(children, gap.unwrap_or(1), area, buf);
        return;
    }
    let constraints: Vec<Constraint> = (0..children.len())
        .map(|i| match sizes.and_then(|s| s.get(i)) {
            Some(Size::Fill(n)) => Constraint::Fill(*n),
            Some(Size::Len(n)) => Constraint::Length(*n),
            Some(Size::Pct(n)) => Constraint::Percentage(*n),
            None => match &*children[i].0 {
                TuiWidget::Spacer { size: Some(n) } => Constraint::Length(*n),
                _ => Constraint::Fill(1),
            },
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

/// A protocol tone in terminal colours; neutral (a package's `muted`) dims.
fn wire_tone(t: vett_protocol::Tone) -> Style {
    match Tone::from_wire(t) {
        Some(t) => tone_style(Some(t)),
        None => Style::new().add_modifier(Modifier::DIM),
    }
}

/// A cell's own style, laid over its row's.
fn cell_style(s: &vett_protocol::CellStyle) -> Style {
    let mut st = s.tone.map_or_else(Style::new, wire_tone);
    if s.bold {
        st = st.add_modifier(Modifier::BOLD);
    }
    if s.dim {
        st = st.add_modifier(Modifier::DIM);
    }
    if s.italic {
        st = st.add_modifier(Modifier::ITALIC);
    }
    st
}

/// How a table draws: tags, column lines, alignment.
#[derive(Clone, Copy)]
struct TableLook {
    tags: bool,
    lines: bool,
    align: Align,
    /// Rows take their tag's tone (terminal colours, foreground only).
    tint: bool,
}

impl TableLook {
    fn line(self, span: RSpan<'_>) -> Line<'_> {
        let l = Line::from(span);
        match self.align {
            Align::Left => l,
            Align::Center => l.centered(),
            Align::Right => l.right_aligned(),
        }
    }
}

#[allow(clippy::too_many_lines, reason = "header, rows and tags in one place")]
fn table(
    keys: Option<&[String]>,
    look: TableLook,
    empty: Option<&str>,
    area: Rect,
    buf: &mut Buffer,
    cx: &Ctx<'_>,
    out: &mut Drawn,
) {
    let m = cx.model;
    let mut area = area;
    if let Some(e) = m.error {
        let message = format!("error: {}", e.message);
        // Wrapped, so that the way out of it (the hint at its end) can be read. Words do not
        // break evenly: one spare line for that.
        let full = text_width(&message).div_ceil(usize::from(area.width.max(1)));
        let lines = u16::try_from(full + usize::from(full > 1)).unwrap_or(u16::MAX);
        let text = Paragraph::new(message.red()).wrap(Wrap { trim: true });
        let [at, rest] =
            Layout::vertical([Constraint::Length(lines.min(4)), Constraint::Fill(1)]).areas(area);
        text.render(at, buf);
        area = rest;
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
        // After a failed refresh the rows are unknown, not none.
        if m.error.is_some() {
            return;
        }
        let [head, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let _ = head;
        Paragraph::new(loading_or(cx, empty.unwrap_or("nothing here")).dim())
            .centered()
            .render(body, buf);
        return;
    }
    let tags = look.tags && m.rows.iter().any(|r| r.tag.is_some());
    // Columns: the selection mark, then each column, with a one-cell `│` column between
    // columns when `lines` is on (ratatui tables have no column rules of their own), then
    // the rule tags.
    let sep = || Cell::from(RSpan::styled("│", Style::new().add_modifier(Modifier::DIM)));
    let tag_width = m
        .rows
        .iter()
        .filter_map(|r| r.tag.as_ref())
        .map(|t| RSpan::from(t.label.as_str()).width() + 2)
        .max()
        .map(|w| u16::try_from(w).unwrap_or(u16::MAX));
    let cell = |r: &vett_protocol::Row, c: &Column| -> RSpan<'static> {
        let mut v = r
            .cells
            .get(&c.key)
            .map_or_else(|| RSpan::from(""), |v| value_span(v, cx.now));
        if let Some(s) = r.styles.get(&c.key) {
            v = v.patch_style(cell_style(s));
        }
        v
    };
    let wants: Vec<Want> = cols
        .iter()
        .map(|c| Want {
            asked: c.width,
            content: m
                .rows
                .iter()
                .map(|r| cell(r, c).width())
                .chain([RSpan::from(c.title.as_str()).width()])
                .max()
                .map_or(0, |w| u16::try_from(w).unwrap_or(u16::MAX)),
        })
        .collect();
    let between = if look.lines {
        cols.len().saturating_sub(1)
    } else {
        0
    };
    let tag_room = tag_width.filter(|_| tags).unwrap_or(0);
    let gaps = cols.len() + between + usize::from(tag_room > 0);
    let taken = 3 + u16::try_from(between + gaps).unwrap_or(u16::MAX);
    let fitted = fit(&wants, area.width.saturating_sub(taken + tag_room));
    let shown = |span: RSpan<'static>, width: u16| -> Line<'static> {
        if span.width() <= usize::from(width) {
            return look.line(span);
        }
        // A path's end says which it is; any other text's start does.
        if span.content.starts_with(['/', '~']) {
            return Line::from(RSpan::styled(tail(&span.content, width), span.style));
        }
        ellipsize(&Line::from(span), usize::from(width))
    };
    let mut widths = vec![Constraint::Length(3)];
    let mut header: Vec<Cell> = vec![Cell::from("")];
    for (i, (c, w)) in cols.iter().zip(&fitted).enumerate() {
        if look.lines && i > 0 {
            widths.push(Constraint::Length(1));
            header.push(sep());
        }
        widths.push(Constraint::Length(*w));
        header.push(Cell::from(shown(RSpan::from(c.title.clone()), *w)));
    }
    if tags {
        widths.push(Constraint::Length(tag_room));
        header.push(Cell::from(""));
    }
    let cursor = m.cursor_in_rows();
    let rows: Vec<RRow> = m
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mark = check_box(m.selected.contains(&r.id));
            let mut cells = vec![Cell::from(mark)];
            for (i, (c, w)) in cols.iter().zip(&fitted).enumerate() {
                if look.lines && i > 0 {
                    cells.push(sep());
                }
                cells.push(Cell::from(shown(cell(r, c), *w)));
            }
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
            let mut row = RRow::new(cells);
            if look.tint
                && let Some(t) = &r.tag
            {
                row = row.style(wire_tone(t.tone));
            }
            if Some(i) == cursor {
                row.style(CURSOR)
            } else {
                row
            }
        })
        .collect();
    let first = m.window.as_ref().map_or(0, |w| w.first);
    for i in 0..rows.len() {
        // Below the header.
        let r = super::mouse::line(area, i + 1);
        out.hit(r, Click::Row(first + i));
        out.hit(
            Rect {
                width: r.width.min(3),
                ..r
            },
            Click::Check(first + i),
        );
    }
    Table::new(rows, widths)
        .header(RRow::new(header).style(Style::new().bold()))
        .column_spacing(1)
        .render(area, buf);
}

fn list(items: &[ListItem], cursor: Option<usize>, area: Rect, buf: &mut Buffer, out: &mut Drawn) {
    let cursor = cursor.and_then(|c| c.checked_sub(1));
    for (y, it) in items.iter().skip(list_skip(cursor, area)).enumerate() {
        if let Some(e) = &it.effect {
            out.hit(super::mouse::line(area, y), Click::Effect(e.clone()));
        }
    }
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
    scrolled_list(items, cursor, area, buf);
}

/// The first item a list in `area` shows, so that the cursor is in view.
fn list_skip(cursor: Option<usize>, area: Rect) -> usize {
    cursor.map_or(0, |c| (c + 1).saturating_sub(usize::from(area.height)))
}

fn scrolled_list(items: Vec<RItem<'_>>, cursor: Option<usize>, area: Rect, buf: &mut Buffer) {
    let skip = list_skip(cursor, area);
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
            RSpan::styled(inner, key_style())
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

/// `key short` groups for a hint bar; neighbours with the same short name, and keys doing
/// exactly the same thing, share it (`k/up up`).
fn hint_groups(keys: &[KeyHelp]) -> Vec<(String, &str)> {
    let mut groups: Vec<(Vec<&str>, &str, &str)> = Vec::new();
    for k in keys {
        let short = k.short_name();
        let same = groups
            .iter()
            .position(|(_, _, help)| !help.is_empty() && *help == k.help);
        match (same, groups.last_mut()) {
            (Some(i), _) => groups[i].0.push(&k.key),
            (None, Some((ks, s, _))) if *s == short && !short.is_empty() => ks.push(&k.key),
            _ => groups.push((vec![&k.key], short, &k.help)),
        }
    }
    groups
        .into_iter()
        .map(|(ks, s, _)| (ks.join("/"), s))
        .collect()
}

fn hint_spans(groups: &[(String, String)]) -> Vec<RSpan<'static>> {
    let mut spans = Vec::new();
    for (ks, help) in groups {
        if !spans.is_empty() {
            spans.push(RSpan::from("  "));
        }
        spans.push(RSpan::styled(ks.clone(), key_style()));
        if !help.is_empty() {
            spans.push(RSpan::from(format!(" {help}")).dim());
        }
    }
    spans
}

/// One line of `key short` pairs: each key's short name ([`KeyHelp::short_name`]).
pub fn hints(keys: &[KeyHelp]) -> Line<'static> {
    let groups: Vec<(String, String)> = hint_groups(keys)
        .into_iter()
        .map(|(k, h)| (k, h.to_owned()))
        .collect();
    Line::from(hint_spans(&groups))
}

fn text_width(s: &str) -> usize {
    RSpan::from(s.to_owned()).width()
}

/// `text` word-wrapped to `width` cells in at most two lines; whatever is left is cut with
/// `…` at the end of the second. A word longer than a line breaks at a character.
pub fn wrap2(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    // Every piece that goes on a line: words, and words wider than a line in chunks.
    let mut pieces: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let mut chunk = String::new();
        for c in word.chars() {
            if text_width(&chunk) + text_width(&c.to_string()) > width {
                pieces.push(std::mem::take(&mut chunk));
            }
            chunk.push(c);
        }
        pieces.push(chunk);
    }
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cut = false;
    for p in pieces {
        let sep = usize::from(!cur.is_empty());
        if text_width(&cur) + sep + text_width(&p) <= width {
            if sep == 1 {
                cur.push(' ');
            }
            cur.push_str(&p);
            continue;
        }
        lines.push(std::mem::take(&mut cur));
        if lines.len() == 2 {
            cut = true;
            break;
        }
        cur = p;
    }
    if !cut && !cur.is_empty() {
        lines.push(cur);
    }
    if cut {
        let last = lines.last_mut().expect("two lines");
        while text_width(last) + 1 > width {
            last.pop();
        }
        let kept = last.trim_end().to_owned();
        *last = format!("{kept}…");
    }
    lines
}

/// What ends hints that do not all fit: `?` opens the help overlay listing every key.
pub const MORE: &str = "… ? more";

/// [`hints`] fitted to `width` cells: every short name if they fit, else as many hints as
/// fit (in order) and [`MORE`]. Never wider than `width`, never cut inside a hint.
pub fn hints_fit(keys: &[KeyHelp], width: u16) -> Line<'static> {
    let width = usize::from(width);
    // The built-in (global) keys are always collapsed behind `?`; the bar shows the view's.
    let view_keys: Vec<KeyHelp> = keys.iter().filter(|k| k.from_view()).cloned().collect();
    let has_global = view_keys.len() < keys.len();
    let short: Vec<(String, String)> = hint_groups(&view_keys)
        .into_iter()
        .map(|(k, h)| (k, h.to_owned()))
        .collect();
    let line = Line::from(hint_spans(&short));
    if !has_global && line.width() <= width {
        return line;
    }
    let more = RSpan::width(&RSpan::from(MORE));
    let mut n = 0;
    while n < short.len() && Line::from(hint_spans(&short[..=n])).width() + 2 + more <= width {
        n += 1;
    }
    let mut spans = hint_spans(&short[..n]);
    if !spans.is_empty() {
        spans.push(RSpan::from("  "));
    }
    if more <= width {
        spans.push(RSpan::styled("… ", Style::new().dim()));
        spans.push(RSpan::styled("?", key_style()));
        spans.push(RSpan::from(" more").dim());
    } else if width > 0 {
        spans = vec![RSpan::from("…").dim()];
    }
    Line::from(spans)
}

/// The hints of one `scope` behind its name: `Item  enter inspect`, or the tab's title for
/// the package's. The global keys collapse into the package line's [`MORE`]. All of them,
/// unnamed, without a scope.
pub fn hints_scoped(
    keys: &[KeyHelp],
    scope: Option<Scope>,
    title: &str,
    width: u16,
) -> Line<'static> {
    const ITEM: &str = "Item";
    let Some(scope) = scope else {
        return hints_fit(keys, width);
    };
    let keep = |k: &&KeyHelp| match scope {
        Scope::Package => k.scope != Scope::Item,
        s => k.scope == s,
    };
    let keys: Vec<KeyHelp> = keys.iter().filter(keep).cloned().collect();
    let name = if scope == Scope::Item { ITEM } else { title };
    // The two lines' keys start in the same column.
    let w = text_width(title).max(text_width(ITEM));
    let pad = " ".repeat(w - text_width(name) + 2);
    let used = u16::try_from(w + 2).unwrap_or(u16::MAX);
    let room = width.saturating_sub(used);
    // Too narrow for the name and a hint: the hints alone.
    if usize::from(room) < text_width(MORE) {
        return hints_fit(&keys, width);
    }
    let mut spans = vec![RSpan::from(format!("{name}{pad}")).bold()];
    spans.extend(hints_fit(&keys, room).spans);
    Line::from(spans)
}

/// Whether `w` is one short line that a `row` lays out at its own width.
fn short(w: &TuiWidget) -> bool {
    match w {
        TuiWidget::Badge { .. } | TuiWidget::Spans { .. } => true,
        TuiWidget::Text { text, .. } => !text.contains('\n'),
        _ => false,
    }
}

/// A short widget's line.
fn short_line(w: &TuiWidget) -> Line<'static> {
    match w {
        TuiWidget::Badge { text, tone } => {
            Line::from(RSpan::styled(format!(" {text} "), badge_style(*tone)))
        }
        TuiWidget::Spans { spans } => spans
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
            .into(),
        TuiWidget::Text {
            text,
            tone,
            bold,
            dim,
            ..
        } => {
            let mut st = tone_style(*tone);
            if *bold {
                st = st.bold();
            }
            if *dim {
                st = st.dim();
            }
            Line::from(RSpan::styled(text.clone(), st))
        }
        _ => Line::default(),
    }
}

/// `line` cut to at most `width` cells at a character boundary, ending in `…` when cut.
pub fn ellipsize(line: &Line<'static>, width: usize) -> Line<'static> {
    if line.width() <= width {
        return line.clone();
    }
    cut(line, width)
}

/// `line` cut to `width - 1` cells at a character boundary, then `…`.
fn cut(line: &Line<'static>, width: usize) -> Line<'static> {
    let mut out = Vec::new();
    let mut used = 0;
    let room = width.saturating_sub(1);
    'spans: for sp in &line.spans {
        let mut taken = String::new();
        for c in sp.content.chars() {
            let cw = RSpan::from(c.to_string()).width();
            if used + cw > room {
                if !taken.is_empty() {
                    out.push(RSpan::styled(taken, sp.style));
                }
                break 'spans;
            }
            used += cw;
            taken.push(c);
        }
        out.push(RSpan::styled(taken, sp.style));
    }
    if width > 0 {
        out.push(RSpan::from("…").dim());
    }
    Line::from(out)
}

/// Keys and values, a pair a line. A value too long for its line continues under itself
/// while there are rows to spare, else it is cut: a path keeps its end.
fn kv(pairs: &[Pair], area: Rect, buf: &mut Buffer) {
    let w = pairs
        .iter()
        .map(|p| p.key.chars().count())
        .max()
        .unwrap_or(0);
    let room = usize::from(area.width).saturating_sub(w + 2).max(1);
    let mut spare = usize::from(area.height).saturating_sub(pairs.len());
    let mut lines: Vec<Line> = Vec::new();
    for p in pairs {
        let extra = text_width(&p.value).div_ceil(room).saturating_sub(1);
        let parts = if extra == 0 {
            vec![p.value.clone()]
        } else if extra <= spare {
            spare -= extra;
            let mut parts = vec![String::new()];
            for c in p.value.chars() {
                let last = parts.last_mut().expect("never empty");
                if text_width(last) + text_width(c.encode_utf8(&mut [0; 4])) > room {
                    parts.push(c.to_string());
                } else {
                    last.push(c);
                }
            }
            parts
        } else if p.value.starts_with(['/', '~']) {
            vec![tail(&p.value, u16::try_from(room).unwrap_or(u16::MAX))]
        } else {
            vec![ellipsize(&Line::from(p.value.clone()), room).to_string()]
        };
        for (i, part) in parts.into_iter().enumerate() {
            let key = if i == 0 { p.key.as_str() } else { "" };
            lines.push(Line::from(vec![
                RSpan::from(format!("{key:<w$}  ")).dim(),
                RSpan::styled(part, tone_style(p.tone)),
            ]));
        }
    }
    Paragraph::new(lines).render(area, buf);
}

/// `…` and as much of the end of `text` as fits in `width` cells.
fn tail(text: &str, width: u16) -> String {
    let mut room = usize::from(width).saturating_sub(1);
    let mut kept: Vec<char> = Vec::new();
    for c in text.chars().rev() {
        let w = text_width(c.encode_utf8(&mut [0; 4]));
        if w > room {
            break;
        }
        room -= w;
        kept.push(c);
    }
    std::iter::once('…').chain(kept.into_iter().rev()).collect()
}

/// A row of short widgets: each at its width, `gap` apart; what does not fit becomes `…`.
fn short_row(children: &[Node], gap: u16, area: Rect, buf: &mut Buffer) {
    let lines: Vec<Line<'static>> = children.iter().map(|c| short_line(&c.0)).collect();
    let width = usize::from(area.width);
    let mut x = 0usize;
    for (i, l) in lines.iter().enumerate() {
        let rest_fits = i + 1 == lines.len();
        let w = l.width();
        let at = Rect {
            x: area.x + u16::try_from(x).unwrap_or(u16::MAX),
            width: u16::try_from(width - x).unwrap_or(0),
            height: 1,
            ..area
        };
        // This one fits and leaves room for `…` (or is the last).
        if x + w <= width && (rest_fits || x + w + usize::from(gap) < width) {
            l.clone().render(at, buf);
            x += w + usize::from(gap);
            continue;
        }
        // More follow: this one ends in `…` even if it would fit alone.
        cut(l, width - x).render(at, buf);
        return;
    }
}

/// The cells a form keeps for its values beside the labels.
const VALUE_ROOM: usize = 26;

/// How a form is filled in, under it; `inside`: a field or the button has the keys.
fn form_help(fields: &[FormFieldSpec], inside: bool) -> Line<'static> {
    if !inside {
        return Line::from("tab: fill in the form".dim());
    }
    let has = |kind: FieldKind| fields.iter().any(|f| f.kind == kind);
    let mut keys = vec![("tab", "next")];
    if has(FieldKind::Select) {
        keys.push(("←/→", "choose"));
    }
    if has(FieldKind::Check) || has(FieldKind::Multi) {
        keys.push(("space", "tick"));
    }
    keys.extend([("enter", "on the button submits"), ("esc", "leave")]);
    let mut spans = Vec::new();
    for (key, what) in keys {
        spans.push(RSpan::styled(key, key_style()));
        spans.push(RSpan::from(format!(" {what}  ")).dim());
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
    out: &mut Drawn,
) {
    let empty = Map::new();
    let values = cx.values.get(id).unwrap_or(&empty);
    let label_width = |f: &FormFieldSpec| f.label.chars().count() + usize::from(f.required);
    // Longer labels go on their own line, so that they do not push the values off a
    // narrow form.
    let longest = usize::from(area.width).saturating_sub(VALUE_ROOM).max(12);
    let w = fields
        .iter()
        .map(label_width)
        .filter(|w| *w <= longest)
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line> = Vec::new();
    let mut popup_at: Option<(u16, &FormFieldSpec)> = None;
    let text_x = area
        .x
        .saturating_add(u16::try_from(w + 2).unwrap_or(u16::MAX));
    let target = |target| Click::Form {
        form: id.to_owned(),
        target,
        text_x,
    };
    for (i, f) in fields.iter().enumerate() {
        let focused = cx.ui.is_focused(cx.root, id, Target::Field(i));
        let label = format!("{}{}", f.label, if f.required { "*" } else { "" });
        let mut label = RSpan::from(format!("{label:<w$}  "));
        if focused {
            label = label.bold().patch_style(crate::theme::key_style());
        }
        let v = field_value(values, f);
        let mut line = if label_width(f) > w {
            out.hit(
                super::mouse::line(area, lines.len()),
                target(Target::Field(i)),
            );
            lines.push(Line::from(label));
            vec![RSpan::from(format!("{:w$}  ", ""))]
        } else {
            vec![label]
        };
        out.hit(
            super::mouse::line(area, lines.len()),
            target(Target::Field(i)),
        );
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
                line.push(check_box(v.as_bool().unwrap_or(false)));
            }
            FieldKind::Multi => {
                lines.push(Line::from(line));
                let picked: Vec<&str> = v
                    .as_array()
                    .map(|a| a.iter().filter_map(Json::as_str).collect())
                    .unwrap_or_default();
                let oc = cx.ui.option(id, &f.key);
                for (j, o) in f.options.iter().enumerate() {
                    let mut l = Line::from(vec![
                        RSpan::from(format!("{:w$}  ", "")),
                        check_box(picked.contains(&o.as_str())),
                        RSpan::from(format!(" {o}")),
                    ]);
                    if focused && j == oc {
                        l = l.style(CURSOR);
                    }
                    out.hit(
                        super::mouse::line(area, lines.len()),
                        Click::Option {
                            form: id.to_owned(),
                            field: i,
                            option: j,
                        },
                    );
                    lines.push(l);
                }
                continue;
            }
        }
        lines.push(Line::from(line));
    }
    lines.push(Line::default());
    if let Some(progress) = cx.busy.get(id) {
        lines.push(Line::from(progress.clone().yellow()));
        lines.push(Line::from("esc: hide this, the action goes on".dim()));
        Paragraph::new(lines).render(area, buf);
        return;
    }
    let mut button = RSpan::from(format!("[ {submit} ]")).bold();
    if cx.ui.is_focused(cx.root, id, Target::Submit) {
        button = button.style(CURSOR.bold());
    }
    let r = super::mouse::line(area, lines.len());
    let width = u16::try_from(button.width()).unwrap_or(u16::MAX);
    out.hit(
        Rect {
            width: r.width.min(width),
            ..r
        },
        target(Target::Submit),
    );
    lines.push(Line::from(button));
    if let Some(e) = cx.ui.errors.get(id) {
        lines.push(Line::from(e.clone().red()));
    }
    lines.push(form_help(fields, cx.ui.focused(cx.root).is_some()));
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
        out.hit(r, Click::Nothing);
        for (y, i) in (list_skip(Some(p.cursor), inner)..items.len()).enumerate() {
            out.hit(super::mouse::line(inner, y), Click::Pick(i));
        }
        scrolled_list(items, Some(p.cursor), inner, buf);
    }
}
/// The last picture of a component; an error in place of it.
fn component(id: &str, area: Rect, buf: &mut Buffer, cx: &Ctx<'_>, out: &mut Drawn) {
    let Some((components, tab)) = cx.components else {
        return;
    };
    out.hit(
        area,
        Click::Component {
            id: id.to_owned(),
            x: area.x,
            y: area.y,
        },
    );
    let place = Place {
        size: vett_api::Size {
            width: f32::from(area.width),
            height: f32::from(area.height),
        },
        scale: 1.0,
        focused: cx.component == Some(id),
    };
    let shown = components.show(tab, id, place);
    if let Some(why) = &shown.error {
        Paragraph::new(why.clone().red())
            .wrap(Wrap { trim: true })
            .render(area, buf);
    } else if let Some(Picture::Cells(rows)) = shown.picture.as_deref() {
        super::canvas::rows(rows, area, buf);
    }
}
