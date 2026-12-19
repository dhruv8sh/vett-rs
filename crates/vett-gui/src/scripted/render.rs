//! egui drawing of [`GuiWidget`] trees. Drawing never mutates the shell: clicks and edits
//! become [`Command`]s for it.

use std::collections::HashMap;

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Ui, Vec2};
use egui_extras::{Column as TableColumn, TableBuilder};
use serde_json::Value as Json;

use super::format;
use super::shell::{Command, Frame};
use super::widget::{Dir, Field, FieldKind, GuiWidget, Size, Submit, Tone, TreeNode};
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
        } => table(
            ui,
            columns.as_deref(),
            show_tags.unwrap_or(true),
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
    }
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
    children: &[super::widget::Node],
    sizes: Option<&[Size]>,
    gap: Option<f32>,
    fill: bool,
    cx: &mut Cx<'_>,
) {
    let gap = gap.unwrap_or(6.0);
    let avail = ui.available_size();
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
    let lens = lengths(sizes, children.len(), total, gap);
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
    let children = [
        super::widget::Node(Box::new(a.clone())),
        super::widget::Node(Box::new(b.clone())),
    ];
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

fn markdown(ui: &mut Ui, text: &str) {
    type Cache = std::sync::Arc<std::sync::Mutex<egui_commonmark::CommonMarkCache>>;
    let id = egui::Id::unique("scripted-markdown-cache");
    let cache: Cache = ui.data_mut(|d| d.get_temp_mut_or_default::<Cache>(id).clone());
    if let Ok(mut c) = cache.lock() {
        egui_commonmark::CommonMarkViewer::new().show(ui, &mut c, text);
    }
}

/// The key bar: the view's keys first, then the built-ins.
pub fn hints(ui: &mut Ui, frame: &Frame) {
    ui.horizontal_wrapped(|ui| {
        for k in &frame.keys {
            ui.label(RichText::new(&k.key).monospace().color(if k.from_view {
                theme::ACCENT
            } else {
                theme::TEXT2
            }));
            ui.label(RichText::new(&k.help).color(theme::TEXT3));
            ui.add_space(8.0);
        }
    });
}

fn table(
    ui: &mut Ui,
    keys: Option<&[String]>,
    show_tags: bool,
    empty: Option<&str>,
    cx: &mut Cx<'_>,
) {
    let data = &cx.frame.table;
    if let Some(e) = &data.error {
        ui.label(RichText::new(format!("refresh failed: {e}")).color(theme::RED));
    }
    if data.rows.is_empty() {
        ui.label(RichText::new(empty.unwrap_or("nothing to show")).color(theme::TEXT3));
        return;
    }
    let cols = table_columns(data, keys);
    let show_tags = show_tags && data.rows.iter().any(|r| r.tag.is_some());
    let mods = ui.input(|i| i.modifiers);
    let mut clicked = None;
    let mut open = None;
    let mut builder = TableBuilder::new(ui)
        .id_salt("scripted-table")
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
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
            for (_, title) in &cols {
                h.col(|ui| {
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
                for (key, _) in &cols {
                    row.col(|ui| {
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
                        if ui.checkbox(&mut b, "").changed() {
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
                                if ui.checkbox(&mut on, o).changed() {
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
                from_view: false,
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
