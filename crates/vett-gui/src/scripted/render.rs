//! egui drawing of [`GuiWidget`] trees. Drawing never mutates the shell: clicks and edits
//! become [`Command`]s for it.

use std::collections::HashMap;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Ui, Vec2};
use egui_extras::{Column as TableColumn, TableBuilder};
use serde_json::Value as Json;

use super::format;
use super::shell::{Command, Frame};
use super::widget::{
    Dir, Field, FieldKind, GuiWidget, Node, Page, Side, Size, Submit, TabSelect, Tone, TreeNode,
    selected_page,
};
use crate::theme;

/// The colour of a tone.
pub fn tone_color(t: Tone) -> Color32 {
    match t {
        Tone::Info => theme::BLUE,
        Tone::Success => theme::GREEN,
        Tone::Warning => theme::YELLOW,
        Tone::Danger => theme::RED,
        Tone::Muted => theme::TEXT3,
    }
}

fn opt_color(t: Option<Tone>) -> Color32 {
    t.map_or(theme::TEXT, tone_color)
}

/// What the user typed into forms, ahead of the shell's copy.
#[derive(Debug, Default)]
pub struct FormBuffers {
    text: HashMap<(String, String), String>,
    /// Values typed but not yet seen back in a frame.
    dirty: HashMap<(String, String), Json>,
}

impl FormBuffers {
    /// Takes the shell's values, except where the user is ahead of it.
    pub fn sync(&mut self, frame: &Frame) {
        for (form, values) in &frame.forms {
            let declared = form_keys(frame, form);
            for key in declared {
                let k = (form.clone(), key.clone());
                let v = values.get(&key).cloned().unwrap_or(Json::Null);
                match self.dirty.get(&k) {
                    Some(d) if *d == v => {
                        self.dirty.remove(&k);
                    }
                    Some(_) => continue,
                    None => {}
                }
                self.text
                    .insert(k, v.as_str().map(str::to_owned).unwrap_or_default());
            }
        }
    }

    fn typed(&mut self, form: &str, key: &str, v: Json) {
        self.dirty.insert((form.to_owned(), key.to_owned()), v);
    }
}

fn form_keys(frame: &Frame, form: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let super::shell::Body::Tree(t) = &frame.body {
        for (id, fields) in t.forms() {
            if id == form {
                out.extend(fields.iter().map(|f| f.key.clone()));
            }
        }
    }
    out
}

/// Drawing context: the frame, form buffers, the commands produced and the clock.
pub struct Cx<'a> {
    pub frame: &'a Frame,
    pub forms: &'a mut FormBuffers,
    pub out: &'a mut Vec<Command>,
    pub now: jiff::Timestamp,
}

/// Draws `w`.
#[allow(clippy::too_many_lines, reason = "one arm per widget")]
pub fn widget(ui: &mut Ui, w: &GuiWidget, cx: &mut Cx<'_>) {
    match w {
        GuiWidget::Col {
            children,
            sizes,
            gap,
        } => stack(ui, false, children, sizes.as_deref(), *gap, false, cx),
        GuiWidget::Row {
            children,
            sizes,
            gap,
        } => stack(ui, true, children, sizes.as_deref(), *gap, false, cx),
        GuiWidget::Block {
            child,
            title,
            border,
            tone,
        } => block(
            ui,
            &child.0,
            title.as_deref(),
            border.unwrap_or(true),
            *tone,
            cx,
        ),
        GuiWidget::Split { dir, ratio, a, b } => split(ui, *dir, *ratio, &a.0, &b.0, cx),
        GuiWidget::Table {
            columns,
            show_tags,
            empty,
            lines,
            align,
        } => table(
            ui,
            columns.as_deref(),
            TableLook {
                tags: show_tags.unwrap_or(true),
                lines: lines.unwrap_or(true),
                align: align.unwrap_or_default(),
            },
            empty.as_deref(),
            cx,
        ),
        GuiWidget::List { items, cursor } => list(ui, items, *cursor),
        GuiWidget::Text {
            text,
            tone,
            bold,
            dim,
            wrap,
        } => text_widget(ui, text, *tone, *bold, *dim, *wrap),
        GuiWidget::Spans { spans } => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for sp in spans {
                    ui.label(rich(&sp.text, sp.tone, sp.bold, sp.dim));
                }
            });
        }
        GuiWidget::Markdown { text } => markdown(ui, text),
        GuiWidget::Badge { text, tone } => {
            badge(ui, text, *tone);
        }
        GuiWidget::Kv { pairs } => {
            egui::Grid::new(ui.next_auto_id())
                .num_columns(2)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    for p in pairs {
                        ui.label(RichText::new(&p.key).color(theme::TEXT3));
                        ui.label(RichText::new(&p.value).color(opt_color(p.tone)));
                        ui.end_row();
                    }
                });
        }
        GuiWidget::Progress { value, label } => {
            let mut bar = egui::ProgressBar::new(value.clamp(0.0, 1.0));
            if let Some(l) = label {
                bar = bar.text(l.as_str());
            }
            ui.add(bar);
        }
        GuiWidget::Tree { nodes, cursor } => {
            let mut n = 0;
            for node in nodes {
                tree_node(ui, node, 0, *cursor, &mut n);
            }
        }
        GuiWidget::Form { id, fields, submit } => form(ui, id, fields, submit, cx),
        GuiWidget::Hints {} => hints(ui, cx.frame),
        GuiWidget::Empty { text } => {
            ui.vertical_centered(|ui| {
                ui.add_space(12.0);
                let text = if cx.frame.table.loading {
                    "loading…"
                } else {
                    text.as_str()
                };
                ui.label(RichText::new(text).color(theme::TEXT3));
            });
        }
        GuiWidget::Button { label, effect } => {
            if ui.button(label).clicked() {
                cx.out.push(Command::Button(effect.clone()));
            }
        }
        GuiWidget::Link { text, url } => {
            ui.hyperlink_to(RichText::new(text).color(theme::LINK), url);
        }
        GuiWidget::Grid {
            children,
            columns,
            gap,
            row_height,
        } => grid(ui, children, *columns, *gap, *row_height, cx),
        GuiWidget::Tabs {
            pages,
            selected,
            select,
        } => tabs(ui, pages, *selected, select.as_ref(), cx),
        GuiWidget::Scroll {
            child, max_height, ..
        } => {
            egui::ScrollArea::vertical()
                .id_salt(ui.next_auto_id())
                .max_height(max_height.unwrap_or(f32::INFINITY))
                .auto_shrink([false, true])
                .show(ui, |ui| widget(ui, &child.0, cx));
        }
        GuiWidget::Card {
            title,
            value,
            subtitle,
            tone,
            child,
        } => card(
            ui,
            title,
            value.as_deref(),
            subtitle.as_deref(),
            *tone,
            child.as_ref(),
            cx,
        ),
        GuiWidget::Sidebar {
            side,
            main,
            width,
            position,
        } => {
            let w = Size::Len(width.unwrap_or(SIDEBAR_WIDTH));
            let (children, sizes) = if position.unwrap_or_default() == Side::Left {
                ([side.clone(), main.clone()], [w, Size::Fill(1.0)])
            } else {
                ([main.clone(), side.clone()], [Size::Fill(1.0), w])
            };
            stack(ui, true, &children, Some(&sizes), Some(6.0), true, cx);
        }
        GuiWidget::Overlay {
            child,
            top,
            width,
            height,
            title,
        } => overlay(
            ui,
            &child.0,
            &top.0,
            width.unwrap_or(60.0),
            height.unwrap_or(50.0),
            title.as_deref(),
            cx,
        ),
        GuiWidget::Spacer { size } => ui.add_space(size.unwrap_or(SPACER)),
    }
}

/// A sidebar's width when the view gives none, in points.
pub const SIDEBAR_WIDTH: f32 = 200.0;

/// A spacer's size when the view gives none, in points.
const SPACER: f32 = 8.0;

fn grid(
    ui: &mut Ui,
    children: &[Node],
    columns: usize,
    gap: Option<f32>,
    row_height: Option<f32>,
    cx: &mut Cx<'_>,
) {
    let cols = columns.max(1);
    let gap = gap.unwrap_or(8.0);
    #[allow(clippy::cast_precision_loss, reason = "column counts are small")]
    let w = ((ui.available_width() - gap * (cols - 1) as f32) / cols as f32).max(0.0);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = gap;
        for line in children.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for c in line {
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        if let Some(h) = row_height {
                            ui.set_min_height(h);
                        }
                        widget(ui, &c.0, cx);
                    });
                }
            });
        }
    });
}

fn tabs(ui: &mut Ui, pages: &[Page], selected: usize, select: Option<&TabSelect>, cx: &mut Cx<'_>) {
    let shown = selected_page(pages, selected);
    ui.horizontal(|ui| {
        for (i, p) in pages.iter().enumerate() {
            let on = shown.is_some_and(|s| std::ptr::eq(s, p));
            let mut t = RichText::new(&p.title).color(if on {
                p.tone.map_or(theme::TEXT, tone_color)
            } else {
                theme::TEXT2
            });
            if on {
                t = t.strong();
            }
            let r = ui.add(egui::Button::selectable(on, t));
            if let Some(b) = &p.badge {
                badge(ui, b, p.tone);
            }
            if let Some(sel) = select
                && r.clicked()
            {
                cx.out.push(Command::SelectPage {
                    state_key: sel.state_key.clone(),
                    index: i + 1,
                });
            }
        }
    });
    ui.separator();
    if let Some(p) = shown {
        widget(ui, &p.child.0, cx);
    }
}

#[allow(clippy::too_many_arguments, reason = "one per card field")]
fn card(
    ui: &mut Ui,
    title: &str,
    value: Option<&str>,
    subtitle: Option<&str>,
    tone: Option<Tone>,
    child: Option<&Node>,
    cx: &mut Cx<'_>,
) {
    let c = tone.map_or(theme::LINE_HI, tone_color);
    egui::Frame::new()
        .fill(theme::BG2)
        .stroke(Stroke::new(1.0, c))
        .corner_radius(CornerRadius::same(theme::R_WIDGET))
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).small().color(theme::TEXT3));
            if let Some(v) = value {
                ui.label(RichText::new(v).size(22.0).strong().color(opt_color(tone)));
            }
            if let Some(s) = subtitle {
                ui.label(RichText::new(s).small().color(theme::TEXT2));
            }
            if let Some(ch) = child {
                widget(ui, &ch.0, cx);
            }
        });
}

/// `pct_w`% by `pct_h`% of `area`, centred.
pub fn centred(area: egui::Rect, pct_w: f32, pct_h: f32) -> egui::Rect {
    let size = Vec2::new(
        area.width() * pct_w.clamp(1.0, 100.0) / 100.0,
        area.height() * pct_h.clamp(1.0, 100.0) / 100.0,
    );
    egui::Rect::from_center_size(area.center(), size)
}

#[allow(clippy::too_many_arguments, reason = "one per overlay field")]
fn overlay(
    ui: &mut Ui,
    child: &GuiWidget,
    top: &GuiWidget,
    pct_w: f32,
    pct_h: f32,
    title: Option<&str>,
    cx: &mut Cx<'_>,
) {
    let area = ui.available_rect_before_wrap();
    widget(ui, child, cx);
    ui.painter()
        .rect_filled(area, 0.0, Color32::from_black_alpha(110));
    let r = centred(area, pct_w, pct_h);
    egui::Area::new(ui.next_auto_id().with("overlay"))
        .order(egui::Order::Foreground)
        .fixed_pos(r.min)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(theme::BG2)
                .stroke(Stroke::new(1.0, theme::LINE_HI))
                .corner_radius(CornerRadius::same(theme::R_WIDGET))
                .inner_margin(12.0)
                .show(ui, |ui| {
                    let inner = r.size() - Vec2::splat(24.0);
                    ui.set_min_size(inner);
                    ui.set_max_size(inner);
                    if let Some(t) = title {
                        ui.label(RichText::new(t).strong().color(theme::TEXT));
                        ui.add_space(4.0);
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("overlay-body")
                        .auto_shrink([false, false])
                        .show(ui, |ui| widget(ui, top, cx));
                });
        });
}

fn block(
    ui: &mut Ui,
    child: &GuiWidget,
    title: Option<&str>,
    border: bool,
    tone: Option<Tone>,
    cx: &mut Cx<'_>,
) {
    let stroke = if border {
        Stroke::new(1.0, tone.map_or(theme::LINE_HI, tone_color))
    } else {
        Stroke::NONE
    };
    egui::Frame::new()
        .fill(theme::BG2)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(theme::R_WIDGET))
        .inner_margin(8.0)
        .show(ui, |ui| {
            if let Some(t) = title {
                ui.label(RichText::new(t).strong().color(opt_color(tone)));
                ui.add_space(4.0);
            }
            widget(ui, child, cx);
        });
}

fn rich(text: &str, tone: Option<Tone>, bold: Option<bool>, dim: Option<bool>) -> RichText {
    let mut t = RichText::new(text).color(opt_color(tone));
    if bold.unwrap_or(false) {
        t = t.strong();
    }
    if dim.unwrap_or(false) {
        t = t.weak();
    }
    t
}

fn text_widget(
    ui: &mut Ui,
    text: &str,
    tone: Option<Tone>,
    bold: Option<bool>,
    dim: Option<bool>,
    wrap: Option<bool>,
) {
    let l = egui::Label::new(rich(text, tone, bold, dim));
    ui.add(if wrap.unwrap_or(true) {
        l.wrap()
    } else {
        l.truncate()
    });
}

fn list(ui: &mut Ui, items: &[super::widget::ListItem], cursor: Option<usize>) {
    for (i, it) in items.iter().enumerate() {
        let on = cursor == Some(i + 1);
        let r = ui.horizontal(|ui| {
            let text = RichText::new(&it.text).color(opt_color(it.tone));
            let _ = ui.selectable_label(on, text);
            if let Some(b) = &it.badge {
                badge(ui, b, it.tone);
            }
        });
        if on {
            r.response.scroll_to_me(None);
        }
    }
}

fn badge(ui: &mut Ui, text: &str, tone: Option<Tone>) -> egui::Response {
    let c = tone.map_or(theme::TEXT2, tone_color);
    egui::Frame::new()
        .fill(c.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, c.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| ui.label(RichText::new(text).small().color(c)))
        .response
}

/// Points for each child along an axis of `total` points.
pub fn lengths(sizes: Option<&[Size]>, n: usize, total: f32, gap: f32) -> Vec<f32> {
    if n == 0 {
        return Vec::new();
    }
    #[allow(clippy::cast_precision_loss, reason = "child counts are small")]
    let avail = (total - gap * (n - 1) as f32).max(0.0);
    let size = |i: usize| {
        sizes
            .and_then(|s| s.get(i))
            .copied()
            .unwrap_or(Size::Fill(1.0))
    };
    let mut fixed = 0.0;
    let mut fills = 0.0;
    for i in 0..n {
        match size(i) {
            Size::Len(l) => fixed += l.max(0.0),
            Size::Pct(p) => fixed += avail * p.clamp(0.0, 100.0) / 100.0,
            Size::Fill(f) => fills += f.max(0.0),
        }
    }
    let rest = (avail - fixed).max(0.0);
    (0..n)
        .map(|i| match size(i) {
            Size::Len(l) => l.max(0.0),
            Size::Pct(p) => avail * p.clamp(0.0, 100.0) / 100.0,
            Size::Fill(f) if fills > 0.0 => rest * f.max(0.0) / fills,
            Size::Fill(_) => 0.0,
        })
        .collect()
}

fn stack(
    ui: &mut Ui,
    horizontal: bool,
    children: &[Node],
    sizes: Option<&[Size]>,
    gap: Option<f32>,
    fill: bool,
    cx: &mut Cx<'_>,
) {
    let gap = gap.unwrap_or(6.0);
    let avail = ui.available_size();
    if horizontal && sizes.is_none() && is_toolbar(children) {
        toolbar(ui, children, gap, cx);
        return;
    }
    if sizes.is_none() {
        // Natural sizes: children take what they need.
        let layout = if horizontal {
            Layout::left_to_right(Align::Min)
        } else {
            Layout::top_down(Align::Min)
        };
        ui.with_layout(layout, |ui| {
            if horizontal {
                ui.spacing_mut().item_spacing.x = gap;
            } else {
                ui.spacing_mut().item_spacing.y = gap;
            }
            for c in children {
                widget(ui, &c.0, cx);
            }
        });
        return;
    }
    let total = if horizontal { avail.x } else { avail.y };
    // A spacer without a size of its own in `sizes` takes its `size`.
    let sizes: Option<Vec<Size>> = sizes.map(|s| {
        children
            .iter()
            .enumerate()
            .map(|(i, c)| match (s.get(i), &*c.0) {
                (Some(z), _) => *z,
                (None, GuiWidget::Spacer { size }) => Size::Len(size.unwrap_or(SPACER)),
                (None, _) => Size::Fill(1.0),
            })
            .collect()
    });
    let lens = lengths(sizes.as_deref(), children.len(), total, gap);
    if horizontal && !fill {
        // A sized row: fixed widths, as tall as its tallest child.
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (c, len) in children.iter().zip(lens) {
                ui.vertical(|ui| {
                    ui.set_width(len);
                    widget(ui, &c.0, cx);
                });
            }
        });
        return;
    }
    let layout = if horizontal {
        Layout::left_to_right(Align::Min)
    } else {
        Layout::top_down(Align::Min)
    };
    ui.with_layout(layout, |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        for (c, len) in children.iter().zip(lens) {
            let size = if horizontal {
                Vec2::new(len, avail.y)
            } else {
                Vec2::new(avail.x, len)
            };
            ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(size);
                ui.set_max_size(size);
                egui::ScrollArea::vertical()
                    .id_salt(ui.next_auto_id())
                    .auto_shrink([false, false])
                    .show(ui, |ui| widget(ui, &c.0, cx));
            });
        }
    });
}

fn split(ui: &mut Ui, dir: Dir, ratio: f32, a: &GuiWidget, b: &GuiWidget, cx: &mut Cx<'_>) {
    let r = ratio.clamp(0.0, 1.0);
    let sizes = [Size::Fill(r), Size::Fill(1.0 - r)];
    let children = [Node(Box::new(a.clone())), Node(Box::new(b.clone()))];
    stack(
        ui,
        dir == Dir::H,
        &children,
        Some(&sizes),
        Some(6.0),
        true,
        cx,
    );
}

fn tree_node(ui: &mut Ui, n: &TreeNode, depth: usize, cursor: Option<usize>, count: &mut usize) {
    *count += 1;
    let on = cursor == Some(*count);
    ui.horizontal(|ui| {
        #[allow(clippy::cast_precision_loss, reason = "depths are small")]
        ui.add_space(depth as f32 * 16.0);
        let mark = if n.children.as_ref().is_some_and(|c| !c.0.is_empty()) {
            "▾ "
        } else {
            "• "
        };
        let _ = ui.selectable_label(
            on,
            RichText::new(format!("{mark}{}", n.text)).color(opt_color(n.tone)),
        );
    });
    if let Some(c) = &n.children {
        for child in &c.0 {
            tree_node(ui, child, depth + 1, cursor, count);
        }
    }
}

/// A check box: a rounded square, filled green with a tick when on, outlined when off; the
/// label is part of what can be clicked.
fn check_box(ui: &mut Ui, on: &mut bool, label: &str) -> egui::Response {
    const SIDE: f32 = 16.0;
    let galley = (!label.is_empty()).then(|| {
        egui::WidgetText::from(RichText::new(label).color(theme::TEXT)).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
    });
    let text_w = galley.as_ref().map_or(0.0, |g| g.size().x + 6.0);
    let height = SIDE.max(galley.as_ref().map_or(0.0, |g| g.size().y));
    let (rect, mut resp) =
        ui.allocate_exact_size(egui::vec2(SIDE + text_w, height), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let box_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + SIDE / 2.0, rect.center().y),
        egui::vec2(SIDE, SIDE),
    );
    let p = ui.painter();
    let hover = resp.hovered();
    if *on {
        p.rect_filled(box_rect, 4.0, theme::GREEN);
        let a = box_rect.left_top();
        let tick = [
            a + egui::vec2(3.5, 8.5),
            a + egui::vec2(6.8, 11.8),
            a + egui::vec2(12.5, 4.5),
        ];
        p.line_segment([tick[0], tick[1]], egui::Stroke::new(2.0, theme::BG0));
        p.line_segment([tick[1], tick[2]], egui::Stroke::new(2.0, theme::BG0));
    } else {
        p.rect_filled(box_rect, 4.0, if hover { theme::BG3 } else { theme::BG2 });
        p.rect_stroke(
            box_rect,
            4.0,
            egui::Stroke::new(1.5, if hover { theme::TEXT2 } else { theme::LINE_HI }),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(g) = galley {
        let pos = egui::pos2(box_rect.right() + 6.0, rect.center().y - g.size().y / 2.0);
        p.galley(pos, g, theme::TEXT);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn markdown(ui: &mut Ui, text: &str) {
    type Cache = std::sync::Arc<std::sync::Mutex<egui_commonmark::CommonMarkCache>>;
    let id = egui::Id::unique("scripted-markdown-cache");
    let cache: Cache = ui.data_mut(|d| d.get_temp_mut_or_default::<Cache>(id).clone());
    if let Ok(mut c) = cache.lock() {
        egui_commonmark::CommonMarkViewer::new().show(ui, &mut c, text);
    }
}

/// The key bar: the view's keys; the built-in (global) keys are always collapsed into the
/// menu, which lists every key.
pub fn hints(ui: &mut Ui, frame: &Frame) {
    let items: Vec<Action<'_>> = frame
        .keys
        .iter()
        .filter(|k| k.from_view)
        .map(Action::Hint)
        .collect();
    let has_global = items.len() < frame.keys.len();
    collapsing(ui, &items, 8.0, &mut Vec::new(), &frame.keys, has_global);
}

/// One item of a row that collapses: a toolbar's button or link, or a key hint.
#[derive(Debug, Clone, Copy)]
enum Action<'a> {
    Button(&'a str, &'a Json),
    Link(&'a str, &'a str),
    Hint(&'a vett_view::KeyHelp),
}

/// The label of the menu that holds what does not fit.
pub const MORE: &str = "⋯";

/// The widest a key's help shows in the full key list, in points; it wraps to at most
/// [`HELP_ROWS`] rows and ends in `…` when cut.
const HELP_WIDTH: f32 = 280.0;
const HELP_ROWS: usize = 2;

/// Whether every child of a `row` is a button or a link (a toolbar).
fn is_toolbar(children: &[Node]) -> bool {
    !children.is_empty()
        && children
            .iter()
            .all(|c| matches!(&*c.0, GuiWidget::Button { .. } | GuiWidget::Link { .. }))
}

fn toolbar(ui: &mut Ui, children: &[Node], gap: f32, cx: &mut Cx<'_>) {
    let items: Vec<Action<'_>> = children
        .iter()
        .filter_map(|c| match &*c.0 {
            GuiWidget::Button { label, effect } => Some(Action::Button(label, effect)),
            GuiWidget::Link { text, url } => Some(Action::Link(text, url)),
            _ => None,
        })
        .collect();
    collapsing(ui, &items, gap, cx.out, &[], false);
}

fn galley_width(ui: &Ui, t: RichText, style: egui::TextStyle) -> f32 {
    egui::WidgetText::from(t)
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, style)
        .size()
        .x
}

fn hint_key(k: &vett_view::KeyHelp) -> RichText {
    RichText::new(&k.key).monospace().color(if k.from_view {
        theme::ACCENT
    } else {
        theme::TEXT2
    })
}

/// The width `a` takes in a row.
fn measure(ui: &Ui, a: Action<'_>) -> f32 {
    let sp = ui.spacing();
    match a {
        Action::Button(l, _) => {
            galley_width(ui, RichText::new(l), egui::TextStyle::Button) + 2.0 * sp.button_padding.x
        }
        Action::Link(t, _) => galley_width(ui, RichText::new(t), egui::TextStyle::Body),
        Action::Hint(k) => {
            galley_width(ui, hint_key(k), egui::TextStyle::Monospace)
                + sp.item_spacing.x
                + galley_width(ui, RichText::new(k.short_name()), egui::TextStyle::Body)
                + 8.0
        }
    }
}

/// `items` left to right, measured: those that do not fit move into a trailing [`MORE`]
/// menu, where buttons run the same effects. For hints the menu lists every key of
/// `all_keys` with its full help.
fn collapsing(
    ui: &mut Ui,
    items: &[Action<'_>],
    gap: f32,
    out: &mut Vec<Command>,
    all_keys: &[vett_view::KeyHelp],
    always_more: bool,
) {
    let avail = ui.available_width();
    let widths: Vec<f32> = items.iter().map(|a| measure(ui, *a) + gap).collect();
    let more_w = galley_width(ui, RichText::new(MORE), egui::TextStyle::Button)
        + 2.0 * ui.spacing().button_padding.x;
    let total: f32 = widths.iter().sum();
    let shown = if total <= avail && !always_more {
        items.len()
    } else {
        let mut used = 0.0;
        widths
            .iter()
            .take_while(|w| {
                used += *w;
                used + more_w <= avail
            })
            .count()
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for a in &items[..shown] {
            draw_action(ui, *a, out, false);
        }
        if shown < items.len() || always_more {
            ui.menu_button(MORE, |ui| {
                if all_keys.is_empty() {
                    for a in &items[shown..] {
                        draw_action(ui, *a, out, true);
                    }
                } else {
                    key_list(ui, all_keys);
                }
            });
        }
    });
}

fn draw_action(ui: &mut Ui, a: Action<'_>, out: &mut Vec<Command>, in_menu: bool) {
    match a {
        Action::Button(label, effect) => {
            if ui.button(label).clicked() {
                out.push(Command::Button(effect.clone()));
                if in_menu {
                    ui.close();
                }
            }
        }
        Action::Link(text, url) => {
            ui.hyperlink_to(RichText::new(text).color(theme::LINK), url);
        }
        Action::Hint(k) => {
            ui.horizontal(|ui| {
                ui.label(hint_key(k));
                ui.label(RichText::new(k.short_name()).color(theme::TEXT3))
                    .on_hover_text(&k.help);
            });
        }
    }
}

/// Every key with its full help, each in at most [`HELP_ROWS`] rows.
pub fn key_list(ui: &mut Ui, keys: &[vett_view::KeyHelp]) {
    egui::Grid::new("key-list")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for k in keys {
                ui.label(hint_key(k));
                ui.scope(|ui| {
                    ui.set_max_width(HELP_WIDTH);
                    ui.add(egui::Label::new(help_job(&k.help)).wrap());
                });
                ui.end_row();
            }
        });
}

/// `help` wrapped to [`HELP_WIDTH`] in at most [`HELP_ROWS`] rows, cut with `…`.
pub fn help_job(help: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(
        help.to_owned(),
        egui::TextFormat {
            font_id: egui::FontId::proportional(13.0),
            color: theme::TEXT2,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: HELP_WIDTH,
        max_rows: HELP_ROWS,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    job
}

/// How a table draws: tags, column lines, alignment.
#[derive(Clone, Copy)]
struct TableLook {
    tags: bool,
    lines: bool,
    align: super::widget::CellAlign,
}

impl TableLook {
    fn layout(self) -> Layout {
        use super::widget::CellAlign;
        match self.align {
            CellAlign::Left => Layout::left_to_right(Align::Center),
            CellAlign::Center => Layout::centered_and_justified(egui::Direction::LeftToRight),
            CellAlign::Right => Layout::right_to_left(Align::Center),
        }
    }

    /// A rule at the left edge of every column but the first.
    fn rule(self, ui: &Ui, column: usize) {
        if self.lines && column > 0 {
            let r = ui.max_rect();
            let x = r.left() - ui.spacing().item_spacing.x / 2.0;
            ui.painter().vline(
                x,
                r.y_range(),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
    }
}

fn table(
    ui: &mut Ui,
    keys: Option<&[String]>,
    look: TableLook,
    empty: Option<&str>,
    cx: &mut Cx<'_>,
) {
    let data = &cx.frame.table;
    if let Some(e) = &data.error {
        ui.label(RichText::new(format!("refresh failed: {e}")).color(theme::RED));
    }
    if data.rows.is_empty() {
        let text = if data.loading {
            "loading…"
        } else {
            empty.unwrap_or("nothing to show")
        };
        ui.label(RichText::new(text).color(theme::TEXT3));
        return;
    }
    let cols = table_columns(data, keys);
    let show_tags = look.tags && data.rows.iter().any(|r| r.tag.is_some());
    let mods = ui.input(|i| i.modifiers);
    let mut clicked = None;
    let mut open = None;
    let mut builder = TableBuilder::new(ui)
        .id_salt("scripted-table")
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(look.layout())
        .auto_shrink([false, false]);
    if show_tags {
        builder = builder.column(TableColumn::auto().at_least(60.0));
    }
    for _ in &cols {
        builder = builder.column(TableColumn::remainder().at_least(60.0).clip(true));
    }
    if let Some(c) = data.cursor {
        builder = builder.scroll_to_row(c, None);
    }
    builder
        .header(24.0, |mut h| {
            if show_tags {
                h.col(|ui| {
                    ui.label(RichText::new("tag").small().color(theme::TEXT3));
                });
            }
            for (i, (_, title)) in cols.iter().enumerate() {
                h.col(|ui| {
                    look.rule(ui, i + usize::from(show_tags));
                    ui.label(RichText::new(title).small().strong().color(theme::TEXT3));
                });
            }
        })
        .body(|body| {
            body.rows(24.0, data.rows.len(), |mut row| {
                let i = row.index();
                let r = &data.rows[i];
                let on = data.cursor == Some(i) || data.selected.contains(&r.id);
                row.set_selected(on);
                if show_tags {
                    row.col(|ui| {
                        if let Some(tag) = &r.tag {
                            badge(ui, &tag.label, Tone::from_protocol(tag.tone));
                        }
                    });
                }
                for (c, (key, _)) in cols.iter().enumerate() {
                    row.col(|ui| {
                        look.rule(ui, c + usize::from(show_tags));
                        let (hit, url) =
                            table_cell(ui, r, key, data.selected.contains(&r.id), cx.now);
                        if hit {
                            clicked = Some(i);
                        }
                        if url.is_some() {
                            open = url;
                        }
                    });
                }
                if row.response().clicked() {
                    clicked = Some(i);
                }
            });
        });
    if let Some(row) = clicked {
        cx.out.push(Command::Click {
            row,
            ctrl: mods.ctrl || mods.command,
            shift: mods.shift,
        });
    }
    if let Some(u) = open {
        ui.ctx().open_url(egui::OpenUrl::new_tab(u));
    }
}

/// `(key, title)` of each shown column.
fn table_columns(data: &super::shell::TableData, keys: Option<&[String]>) -> Vec<(String, String)> {
    match keys {
        Some(k) => k
            .iter()
            .map(|key| {
                let title = data
                    .columns
                    .iter()
                    .find(|c| &c.key == key)
                    .map_or_else(|| key.clone(), |c| c.title.clone());
                (key.clone(), title)
            })
            .collect(),
        None => data
            .columns
            .iter()
            .map(|c| (c.key.clone(), c.title.clone()))
            .collect(),
    }
}

/// Draws one cell: whether it was clicked (as a row), and a link it opened.
fn table_cell(
    ui: &mut Ui,
    row: &vett_protocol::Row,
    key: &str,
    selected: bool,
    now: jiff::Timestamp,
) -> (bool, Option<String>) {
    let c = row
        .cells
        .get(key)
        .map(|v| format::cell(v, now))
        .unwrap_or_default();
    let mut open = None;
    let resp = if c.badge {
        badge(ui, &c.text, c.tone)
    } else if let Some(url) = &c.url {
        let l = ui.link(RichText::new(&c.text).color(theme::LINK));
        if l.clicked() {
            open = Some(url.clone());
        }
        l
    } else {
        let mut label = RichText::new(&c.text);
        if selected {
            label = label.color(theme::ACCENT);
        }
        ui.add(
            egui::Label::new(label)
                .selectable(false)
                .sense(Sense::click()),
        )
    };
    let hit = resp.clicked() && c.url.is_none();
    if let Some(h) = &c.hover {
        let _ = resp.on_hover_text(h);
    }
    (hit, open)
}

fn form(ui: &mut Ui, id: &str, fields: &[Field], submit: &Submit, cx: &mut Cx<'_>) {
    let values = cx.frame.forms.get(id).cloned().unwrap_or_default();
    egui::Grid::new(("form", id))
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            for f in fields {
                let label = if f.required.unwrap_or(false) {
                    format!("{} *", f.label)
                } else {
                    f.label.clone()
                };
                ui.label(label);
                let k = (id.to_owned(), f.key.clone());
                let set = |cx: &mut Cx<'_>, v: Json| {
                    cx.forms.typed(id, &f.key, v.clone());
                    cx.out.push(Command::FormSet {
                        form: id.to_owned(),
                        key: f.key.clone(),
                        value: v,
                    });
                };
                match f.kind {
                    FieldKind::Text | FieldKind::Secret => {
                        let buf = cx.forms.text.entry(k).or_default();
                        let edit = egui::TextEdit::singleline(buf)
                            .password(f.kind == FieldKind::Secret)
                            .desired_width(280.0);
                        if ui.add(edit).changed() {
                            let v = Json::String(buf.clone());
                            set(cx, v);
                        }
                    }
                    FieldKind::Select => {
                        let cur = values
                            .get(&f.key)
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let mut pick = None;
                        egui::ComboBox::from_id_salt(("form-select", id, &f.key))
                            .selected_text(&cur)
                            .show_ui(ui, |ui| {
                                for o in f.options.iter().flatten() {
                                    if ui.selectable_label(*o == cur, o).clicked() {
                                        pick = Some(o.clone());
                                    }
                                }
                            });
                        if let Some(p) = pick {
                            set(cx, Json::String(p));
                        }
                    }
                    FieldKind::Check => {
                        let mut b = values.get(&f.key).and_then(Json::as_bool).unwrap_or(false);
                        if check_box(ui, &mut b, "").changed() {
                            set(cx, Json::Bool(b));
                        }
                    }
                    FieldKind::Multi => {
                        let cur: Vec<String> = values
                            .get(&f.key)
                            .and_then(Json::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut next = None;
                        ui.horizontal_wrapped(|ui| {
                            for o in f.options.iter().flatten() {
                                let mut on = cur.contains(o);
                                if check_box(ui, &mut on, o).changed() {
                                    let mut v: Vec<String> =
                                        cur.iter().filter(|c| *c != o).cloned().collect();
                                    if on {
                                        v.push(o.clone());
                                    }
                                    next = Some(v);
                                }
                            }
                        });
                        if let Some(v) = next {
                            set(cx, Json::Array(v.into_iter().map(Json::String).collect()));
                        }
                    }
                }
                ui.end_row();
            }
        });
    if let Some(e) = cx.frame.form_errors.get(id) {
        ui.label(RichText::new(e).color(theme::RED));
    }
    if ui.button(&submit.label).clicked() {
        cx.out.push(Command::FormSubmit {
            form: id.to_owned(),
            action: submit.action.clone(),
            args: submit.args.clone().unwrap_or(Json::Null),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted::shell::{Body, TableData};
    use serde_json::json;
    use vett_protocol::{Column, Row, RuleTag, ValueKind};

    fn tree(v: &Json) -> GuiWidget {
        serde_json::from_value(v.clone()).unwrap()
    }

    /// Runs one headless frame drawing `frame`'s body; returns the text drawn and the
    /// commands produced.
    fn draw(frame: &Frame, input: egui::RawInput) -> (Vec<String>, Vec<Command>, usize) {
        let ctx = egui::Context::default();
        let mut forms = FormBuffers::default();
        forms.sync(frame);
        let mut out = Vec::new();
        let mut run = |input: egui::RawInput| {
            let input = egui::RawInput {
                screen_rect: Some(screen()),
                ..input
            };
            let mut o = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if let Body::Tree(t) = &frame.body {
                        let mut cx = Cx {
                            frame,
                            forms: &mut forms,
                            out: &mut out,
                            now: "2026-12-19T12:00:00Z".parse().unwrap(),
                        };
                        widget(ui, t, &mut cx);
                    }
                });
            });
            o.textures_delta.clear();
            o
        };
        // Layout settles on the second pass; the input goes to the third.
        run(egui::RawInput::default());
        run(egui::RawInput::default());
        let o = run(input);
        let mut texts = Vec::new();
        let n = o.shapes.len();
        for s in &o.shapes {
            collect(&s.shape, &mut texts);
        }
        (texts, out, n)
    }

    fn screen() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 2400.0))
    }

    fn collect(s: &egui::Shape, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }

    fn frame_with(body: &Json) -> Frame {
        Frame {
            body: Body::Tree(tree(body)),
            ..Frame::default()
        }
    }

    fn has(texts: &[String], s: &str) -> bool {
        texts.iter().any(|t| t.contains(s))
    }

    #[test]
    fn splits_draw_both_panes() {
        for dir in ["h", "v"] {
            let f = frame_with(
                &json!({ "type": "split", "dir": dir, "ratio": 0.5, "a": { "type": "text", "text": "left" }, "b": { "type": "text", "text": "right" } }),
            );
            let (texts, _, _) = draw(&f, egui::RawInput::default());
            assert!(
                has(&texts, "left") && has(&texts, "right"),
                "{dir}: {texts:?}"
            );
        }
    }

    #[test]
    fn every_widget_draws() {
        let f = frame_with(&json!({ "type": "col", "children": [
            { "type": "text", "text": "hello text", "bold": true },
            { "type": "spans", "spans": [{ "text": "span-a" }, { "text": "span-b", "tone": "danger" }] },
            { "type": "badge", "text": "badge-x", "tone": "success" },
            { "type": "kv", "pairs": [{ "key": "kv-key", "value": "kv-value" }] },
            { "type": "progress", "value": 0.5, "label": "half way" },
            { "type": "list", "items": [{ "text": "item-1", "badge": "b1" }, { "text": "item-2" }], "cursor": 2 },
            { "type": "tree", "nodes": [{ "text": "root", "children": [{ "text": "leaf" }] }] },
            { "type": "markdown", "text": "# Heading md\n\nbody md" },
            { "type": "link", "text": "docs link", "url": "https://example.com" },
            { "type": "button", "label": "press me", "effect": { "notify": "hi" } },
            { "type": "block", "title": "block title", "child": { "type": "empty", "text": "empty text" } },
            { "type": "row", "sizes": [{ "len": 80 }, { "fill": 1 }], "children": [{ "type": "text", "text": "r1" }, { "type": "text", "text": "r2" }] },
            { "type": "split", "dir": "h", "ratio": 0.5, "a": { "type": "text", "text": "left" }, "b": { "type": "text", "text": "right" } },
        ] }));
        let f = Frame {
            keys: vec![vett_view::KeyHelp {
                key: "j".into(),
                help: "down".into(),
                short: None,
                from_view: true,
            }],
            ..f
        };
        let (texts, out, shapes) = draw(&f, egui::RawInput::default());
        assert!(shapes > 10);
        for s in [
            "hello text",
            "span-a",
            "span-b",
            "badge-x",
            "kv-key",
            "kv-value",
            "half way",
            "item-1",
            "b1",
            "root",
            "leaf",
            "Heading md",
            "body md",
            "docs link",
            "press me",
            "block title",
            "empty text",
            "left",
            "right",
            "r1",
            "r2",
        ] {
            assert!(has(&texts, s), "{s} not drawn in {texts:?}");
        }
        assert_eq!(out, []);
        let f = Frame {
            keys: f.keys.clone(),
            ..frame_with(&json!({ "type": "hints" }))
        };
        let (texts, _, _) = draw(&f, egui::RawInput::default());
        assert!(has(&texts, "down") && has(&texts, "j"), "{texts:?}");
    }

    fn table_frame() -> Frame {
        let mut f = frame_with(&json!({ "type": "table" }));
        f.table = TableData {
            columns: vec![
                Column {
                    key: "name".into(),
                    title: "Name".into(),
                    kind: ValueKind::String,
                    sortable: true,
                    width: None,
                },
                Column {
                    key: "at".into(),
                    title: "Updated".into(),
                    kind: ValueKind::Timestamp,
                    sortable: true,
                    width: None,
                },
            ],
            rows: vec![
                Row {
                    tag: Some(RuleTag {
                        rule: "stale".into(),
                        label: "stale-tag".into(),
                        tone: vett_protocol::Tone::Warning,
                    }),
                    ..Row::new("a").cell("name", "alpha").cell(
                        "at",
                        vett_protocol::Value::Timestamp("2026-12-19T09:00:00Z".parse().unwrap()),
                    )
                },
                Row::new("b").cell("name", "beta"),
            ],
            cursor: Some(0),
            selected: std::iter::once(vett_protocol::RowId::from("b")).collect(),
            error: None,
            loading: false,
        };
        f
    }

    #[test]
    fn tables_draw_rows_tags_and_ages() {
        let (texts, _, _) = draw(&table_frame(), egui::RawInput::default());
        for s in ["Name", "Updated", "alpha", "beta", "stale-tag", "3h ago"] {
            assert!(has(&texts, s), "{s} not drawn in {texts:?}");
        }
    }

    /// Vertical line segments and where the cell `text` is drawn, after one settled frame.
    fn rules_and_text(frame: &Frame, text: &str) -> (usize, Option<egui::Rect>, egui::Rect) {
        let ctx = egui::Context::default();
        let mut forms = FormBuffers::default();
        forms.sync(frame);
        let mut out = Vec::new();
        let mut last = None;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let mut o = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if let Body::Tree(t) = &frame.body {
                        let mut cx = Cx {
                            frame,
                            forms: &mut forms,
                            out: &mut out,
                            now: "2026-12-19T12:00:00Z".parse().unwrap(),
                        };
                        widget(ui, t, &mut cx);
                    }
                });
            });
            o.textures_delta.clear();
            last = Some(o);
        }
        let o = last.unwrap();
        let mut rules = 0;
        let mut at = None;
        let mut clip = screen();
        for c in &o.shapes {
            match &c.shape {
                egui::Shape::LineSegment { points, .. }
                    if (points[0].x - points[1].x).abs() < 0.01 =>
                {
                    rules += 1;
                }
                egui::Shape::Text(t) if t.galley.text() == text => {
                    at = Some(t.visual_bounding_rect());
                    clip = c.clip_rect;
                }
                _ => {}
            }
        }
        (rules, at, clip)
    }

    #[test]
    fn tables_draw_column_lines_and_center_text() {
        let mut f = table_frame();
        f.body = Body::Tree(tree(&json!({ "type": "table", "show_tags": false })));
        let (with_lines, at, cell) = rules_and_text(&f, "alpha");
        let at = at.expect("alpha drawn");
        let gap = (at.center().x - cell.center().x).abs();
        assert!(gap < 2.0, "centred in its cell: text {at:?}, cell {cell:?}");

        f.body = Body::Tree(tree(
            &json!({ "type": "table", "show_tags": false, "lines": false, "align": "left" }),
        ));
        let (without, at, cell) = rules_and_text(&f, "alpha");
        // Two columns: a rule on the header and on each of the 2 rows; egui's own resize
        // handle is the only vertical line left without them.
        assert_eq!(with_lines - without, 3, "{with_lines} vs {without}");
        let at = at.expect("alpha drawn");
        assert!(
            at.left() - cell.left() < 6.0,
            "left-aligned: text {at:?}, cell {cell:?}"
        );
    }

    #[test]
    fn table_align_and_lines_decode() {
        assert!(matches!(
            tree(&json!({ "type": "table", "align": "right", "lines": false })),
            GuiWidget::Table {
                align: Some(super::super::widget::CellAlign::Right),
                lines: Some(false),
                ..
            }
        ));
    }

    #[test]
    fn tables_choose_columns_and_hide_tags() {
        let mut f = table_frame();
        f.body = Body::Tree(tree(
            &json!({ "type": "table", "columns": ["name"], "show_tags": false }),
        ));
        let (texts, _, _) = draw(&f, egui::RawInput::default());
        assert!(has(&texts, "alpha"));
        assert!(
            !has(&texts, "Updated") && !has(&texts, "stale-tag"),
            "{texts:?}"
        );
    }

    #[test]
    fn empty_tables_say_so() {
        let mut f = frame_with(&json!({ "type": "table", "empty": "no rows here" }));
        f.table = TableData::default();
        let (texts, _, _) = draw(&f, egui::RawInput::default());
        assert!(has(&texts, "no rows here"), "{texts:?}");
    }

    fn click_at(pos: egui::Pos2, modifiers: egui::Modifiers) -> egui::RawInput {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::PointerMoved(pos),
                button(true),
                button(false),
            ],
            ..Default::default()
        }
    }

    /// Where `text` was drawn on a settled frame.
    fn find(frame: &Frame, text: &str) -> egui::Pos2 {
        let ctx = egui::Context::default();
        let mut forms = FormBuffers::default();
        let mut out = Vec::new();
        let mut pos = None;
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(screen()),
                ..Default::default()
            };
            let mut o = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if let Body::Tree(t) = &frame.body {
                        let mut cx = Cx {
                            frame,
                            forms: &mut forms,
                            out: &mut out,
                            now: jiff::Timestamp::now(),
                        };
                        widget(ui, t, &mut cx);
                    }
                });
            });
            o.textures_delta.clear();
            for s in &o.shapes {
                if let egui::Shape::Text(t) = &s.shape
                    && t.galley.text().contains(text)
                {
                    pos = Some(t.visual_bounding_rect().center());
                }
            }
        }
        pos.unwrap_or_else(|| panic!("{text} not drawn"))
    }

    #[test]
    fn clicking_a_row_moves_the_cursor_with_modifiers() {
        let f = table_frame();
        let at = find(&f, "beta");
        let (_, out, _) = draw(&f, click_at(at, egui::Modifiers::NONE));
        assert_eq!(
            out,
            [Command::Click {
                row: 1,
                ctrl: false,
                shift: false
            }]
        );
        let (_, out, _) = draw(&f, click_at(at, egui::Modifiers::CTRL));
        assert!(
            matches!(
                out[..],
                [Command::Click {
                    row: 1,
                    ctrl: true,
                    ..
                }]
            ),
            "{out:?}"
        );
        let (_, out, _) = draw(&f, click_at(at, egui::Modifiers::SHIFT));
        assert!(
            matches!(
                out[..],
                [Command::Click {
                    row: 1,
                    shift: true,
                    ..
                }]
            ),
            "{out:?}"
        );
    }

    #[test]
    fn buttons_send_their_effect() {
        let f = frame_with(
            &json!({ "type": "button", "label": "Go there", "effect": { "open_tab": "prs" } }),
        );
        let at = find(&f, "Go there");
        let (_, out, _) = draw(&f, click_at(at, egui::Modifiers::NONE));
        assert_eq!(out, [Command::Button(json!({ "open_tab": "prs" }))]);
    }

    fn form_frame() -> Frame {
        let mut f = frame_with(&json!({ "type": "form", "id": "new", "fields": [
            { "key": "title", "label": "Title", "kind": "text", "required": true },
            { "key": "token", "label": "Token", "kind": "secret" },
            { "key": "env", "label": "Env", "kind": "select", "options": ["dev", "prod"] },
            { "key": "draft", "label": "Draft", "kind": "check" },
            { "key": "labels", "label": "Labels", "kind": "multi", "options": ["bug", "ui"] },
        ], "submit": { "label": "Create it", "action": "create", "args": { "kind": "task" } } }));
        f.forms.insert(
            "new".into(),
            json!({ "title": "hello", "token": "s3cret", "env": "prod", "labels": ["ui"] })
                .as_object()
                .unwrap()
                .clone(),
        );
        f.form_errors.insert(
            "new".into(),
            "form `new`: required field `x` is empty".into(),
        );
        f
    }

    #[test]
    fn forms_draw_fields_masks_secrets_and_errors() {
        let (texts, _, _) = draw(&form_frame(), egui::RawInput::default());
        for s in [
            "Title *",
            "Token",
            "Env",
            "prod",
            "Draft",
            "bug",
            "ui",
            "Create it",
            "hello",
            "required field",
        ] {
            assert!(has(&texts, s), "{s} not drawn in {texts:?}");
        }
        assert!(!has(&texts, "s3cret"), "secret shown: {texts:?}");
    }

    #[test]
    fn submitting_a_form_sends_its_action() {
        let f = form_frame();
        let at = find(&f, "Create it");
        let (_, out, _) = draw(&f, click_at(at, egui::Modifiers::NONE));
        assert_eq!(
            out,
            [Command::FormSubmit {
                form: "new".into(),
                action: "create".into(),
                args: json!({ "kind": "task" })
            }]
        );
    }

    #[test]
    fn checking_a_box_sets_the_field() {
        let f = form_frame();
        let at = find(&f, "bug");
        let (_, out, _) = draw(&f, click_at(at, egui::Modifiers::NONE));
        assert_eq!(
            out,
            [Command::FormSet {
                form: "new".into(),
                key: "labels".into(),
                value: json!(["ui", "bug"])
            }]
        );
    }

    #[test]
    fn buffers_follow_the_shell_unless_the_user_is_ahead() {
        let mut f = form_frame();
        let mut b = FormBuffers::default();
        b.sync(&f);
        assert_eq!(b.text[&("new".into(), "title".into())], "hello");
        b.typed("new", "title", json!("hello!"));
        b.sync(&f);
        assert_eq!(
            b.text[&("new".into(), "title".into())],
            "hello",
            "ahead: kept"
        );
        f.forms
            .get_mut("new")
            .unwrap()
            .insert("title".into(), json!("hello!"));
        b.sync(&f);
        assert!(b.dirty.is_empty());
        f.forms.get_mut("new").unwrap().clear();
        b.sync(&f);
        assert_eq!(
            b.text[&("new".into(), "title".into())],
            "",
            "cleared by the shell"
        );
    }

    #[test]
    fn lengths_share_space() {
        let l = lengths(
            Some(&[Size::Len(100.0), Size::Fill(1.0), Size::Fill(3.0)]),
            3,
            520.0,
            10.0,
        );
        assert_eq!(l, vec![100.0, 100.0, 300.0]);
        let l = lengths(Some(&[Size::Pct(25.0)]), 2, 400.0, 0.0);
        assert_eq!(l, vec![100.0, 300.0]);
        assert_eq!(lengths(None, 0, 100.0, 0.0), Vec::<f32>::new());
    }
}
