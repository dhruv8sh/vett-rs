//! egui drawing of [`GuiWidget`] trees. Drawing never mutates the shell: clicks and edits
//! become [`Command`]s for it.

use std::collections::HashMap;

use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Ui, Vec2};
use egui_extras::{Column as TableColumn, TableBuilder};
use serde_json::Value as Json;

use super::format;
use super::shell::{Command, Frame};
use super::widget::{
    Dir, Field, FieldKind, GuiWidget, Node, Page, Size, Submit, TabSelect, Tone, selected_page,
};
use crate::components::{self as c, Button, Kbd};
use crate::icons::Icon;
use crate::theme;
use vett_view::Scope;

/// The colour of a tone.
pub fn tone_color(t: Tone) -> Color32 {
    match t {
        Tone::Info => theme::blue(),
        Tone::Success => theme::green(),
        Tone::Warning => theme::yellow(),
        Tone::Danger => theme::red(),
        Tone::Muted => theme::text3(),
        Tone::Accent => theme::accent(),
    }
}

/// A protocol tone's colour; neutral (a package's `muted`) is the muted text colour.
fn wire_color(t: vett_protocol::Tone) -> Color32 {
    Tone::from_protocol(t).map_or(theme::text3(), tone_color)
}

/// A widget tone as a component tone.
fn ctone(t: Option<Tone>) -> c::Tone {
    match t {
        Some(Tone::Info) => c::Tone::Info,
        Some(Tone::Success) => c::Tone::Success,
        Some(Tone::Warning) => c::Tone::Warning,
        Some(Tone::Danger) => c::Tone::Danger,
        Some(Tone::Muted | Tone::Accent) | None => c::Tone::Neutral,
    }
}

fn opt_color(t: Option<Tone>) -> Color32 {
    t.map_or(theme::text(), tone_color)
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
            tint,
        } => table(
            ui,
            columns.as_deref(),
            TableLook {
                tags: show_tags.unwrap_or(true),
                lines: lines.unwrap_or(true),
                align: align.unwrap_or_default(),
                tint: tint.unwrap_or(true),
            },
            empty.as_deref(),
            cx,
        ),
        GuiWidget::List { items, cursor } => list(ui, items, *cursor, cx.out),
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
        GuiWidget::Kv { pairs } => c::key_values(
            ui,
            ui.next_auto_id(),
            pairs.iter().map(|p| {
                (
                    p.key.clone(),
                    p.value.clone(),
                    p.tone.map(|t| ctone(Some(t))),
                )
            }),
            cx.now,
        ),
        GuiWidget::Form { id, fields, submit } => form(ui, id, fields, submit, cx),
        GuiWidget::Hints { scope } => hints(ui, cx.frame, *scope),
        GuiWidget::Empty { text } => {
            let loading = cx.frame.table.loading;
            let title = if loading { "loading…" } else { text.as_str() };
            c::empty_state(ui, Icon::Folder, title, None, loading);
        }
        GuiWidget::Button {
            label,
            effect,
            variant,
        } => {
            let b = Button::new(label)
                .icon_opt(c::icon_for_label(label))
                .variant(button_variant(label, *variant));
            if ui.add(b).clicked() {
                cx.out.push(Command::Button(effect.clone()));
            }
        }
        GuiWidget::Link { text, url } => {
            ui.hyperlink_to(RichText::new(text).color(theme::link()), url);
        }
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
        GuiWidget::Component { id, height, .. } => {
            if let (Some(components), Some(tab)) = (&cx.frame.components, &cx.frame.active) {
                super::component::component(ui, components, &tab.0, id, *height);
            }
        }
    }
}

/// A spacer's size when the view gives none, in points.
const SPACER: f32 = 8.0;

/// The space between widgets inside a pane (a stack's gap is only between its children).
const DEFAULT_SPACING: Vec2 = Vec2::new(8.0, 6.0);

/// The least height of a column's `fill` child.
const FILL_MIN_HEIGHT: f32 = 120.0;

/// Below this width a side-by-side split stacks instead: two panes would both be too narrow.
const SPLIT_MIN_WIDTH: f32 = 760.0;
/// ... unless the window is also too short for two panes above each other.
const STACK_MIN_HEIGHT: f32 = 480.0;

fn tabs(ui: &mut Ui, pages: &[Page], selected: usize, select: Option<&TabSelect>, cx: &mut Cx<'_>) {
    let shown = selected_page(pages, selected);
    let items: Vec<_> = pages
        .iter()
        .map(|p| {
            (
                p.title.clone(),
                p.badge.clone(),
                p.tone.map(|t| ctone(Some(t))),
            )
        })
        .collect();
    let on = shown.and_then(|s| pages.iter().position(|p| std::ptr::eq(s, p)));
    let id = ui.next_auto_id();
    if let Some(i) = c::segmented(ui, id, &items, on)
        && let Some(sel) = select
    {
        cx.out.push(Command::SelectPage {
            state_key: sel.state_key.clone(),
            index: i + 1,
        });
    }
    ui.add_space(c::space::MD);
    if let Some(p) = shown {
        widget(ui, &p.child.0, cx);
    }
}

/// The widest a dialog with a form gets, in points.
const FORM_WIDTH: f32 = 560.0;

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
    let mut r = centred(area, pct_w, pct_h);
    if !top.forms().is_empty() {
        r = egui::Rect::from_center_size(
            r.center(),
            Vec2::new(
                r.width().min(FORM_WIDTH),
                ui.ctx().content_rect().height() * 0.9,
            ),
        );
    }
    // A titled block is the dialog itself, not a card inside it.
    let (title, body) = match top {
        GuiWidget::Block {
            child,
            title: Some(t),
            ..
        } if title.is_none() => (Some(t.as_str()), &*child.0),
        _ => (title, top),
    };
    let modal = egui::Modal::new(ui.next_auto_id().with("overlay"))
        .backdrop_color(Color32::from_black_alpha(130))
        .frame(c::dialog())
        .show(ui.ctx(), |ui| {
            let inner = r.size() - Vec2::splat(2.0 * c::DIALOG_PAD);
            ui.set_width(inner.x);
            ui.set_max_height(inner.y);
            let mut close = false;
            ui.horizontal(|ui| {
                if let Some(t) = title {
                    c::dialog_title(ui, t);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui
                        .add(c::IconButton::new(Icon::Close, "Close (esc)"))
                        .clicked();
                });
            });
            ui.add_space(c::space::MD);
            egui::ScrollArea::vertical()
                .id_salt("overlay-body")
                .max_height(inner.y - 42.0)
                .auto_shrink([false, true])
                .show(ui, |ui| widget(ui, body, cx));
            close
        });
    // The view closes it, as for the key.
    if modal.inner || modal.backdrop_response.clicked() {
        cx.out.push(Command::Key("esc".into()));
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
    let t = tone.map(|t| ctone(Some(t)));
    c::panel(ui, title, t, border, |ui| widget(ui, child, cx));
}

fn rich(text: &str, tone: Option<Tone>, bold: Option<bool>, dim: Option<bool>) -> RichText {
    let mut t = RichText::new(text).color(opt_color(tone));
    if bold.unwrap_or(false) {
        t = t.strong();
    }
    if dim.unwrap_or(false) {
        t = t.color(tone.map_or(theme::text3(), |t| tone_color(t).gamma_multiply(0.7)));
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

fn list(
    ui: &mut Ui,
    items: &[super::widget::ListItem],
    cursor: Option<usize>,
    out: &mut Vec<Command>,
) {
    for (i, it) in items.iter().enumerate() {
        let on = cursor == Some(i + 1);
        let sense = if it.effect.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), sense);
        if let Some(e) = &it.effect {
            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                out.push(Command::Button(e.clone()));
            }
        }
        let hover = ui
            .ctx()
            .animate_bool_with_time(resp.id.with("h"), resp.hovered(), c::MOTION);
        let fill = if on {
            theme::bg3()
        } else {
            theme::bg3().gamma_multiply(hover * 0.6)
        };
        ui.painter().rect_filled(rect, theme::R_WIDGET, fill);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(Vec2::new(12.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        // Not selectable: the text must not take the row's click.
        child.add(
            egui::Label::new(RichText::new(&it.text).color(opt_color(it.tone))).selectable(false),
        );
        if let Some(b) = &it.badge {
            child.with_layout(Layout::right_to_left(Align::Center), |ui| {
                badge(ui, b, it.tone);
            });
        }
        if on {
            resp.scroll_to_me(None);
        }
    }
}

fn badge(ui: &mut Ui, text: &str, tone: Option<Tone>) -> egui::Response {
    ui.add(c::Badge::new(text, ctone(tone)))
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
    let gap = gap.unwrap_or(10.0);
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
    if !horizontal {
        column(ui, children, &sizes.unwrap_or_default(), gap, cx);
        return;
    }
    let lens = lengths(sizes.as_deref(), children.len(), total, gap);
    if !fill {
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
    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (c, len) in children.iter().zip(lens) {
            pane(ui, Vec2::new(len, avail.y), &c.0, cx);
        }
    });
}

/// A child in exactly `size`, scrolling when it is taller.
fn pane(ui: &mut Ui, size: Vec2, w: &GuiWidget, cx: &mut Cx<'_>) {
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing = DEFAULT_SPACING;
        ui.set_min_size(size);
        ui.set_max_size(size);
        egui::ScrollArea::vertical()
            .id_salt(ui.next_auto_id())
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show(ui, |ui| widget(ui, w, cx));
    });
}

/// A sized column. Packages give lengths in rows of a terminal as often as in points, so a
/// `len` is a minimum: the child is as tall as its content. `fill` children share the rest,
/// from the heights the others took last frame (a first frame is drawn again at once).
fn column(ui: &mut Ui, children: &[Node], sizes: &[Size], gap: f32, cx: &mut Cx<'_>) {
    let avail = ui.available_size();
    let id = ui.next_auto_id().with("column");
    let known: Option<Vec<f32>> = ui.data(|d| d.get_temp(id));
    let known = known.filter(|k| k.len() == children.len());
    let grown: Vec<Size> = sizes
        .iter()
        .enumerate()
        .map(|(i, s)| match (s, &known) {
            (Size::Len(l), Some(k)) => Size::Len(l.max(k[i])),
            _ => *s,
        })
        .collect();
    let lens = lengths(Some(&grown), children.len(), avail.y, gap);
    let mut taken = vec![0.0; children.len()];
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = gap;
        for (i, c) in children.iter().enumerate() {
            if let Size::Len(min) = sizes[i] {
                let r = ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = DEFAULT_SPACING;
                    ui.set_width(avail.x);
                    match &*c.0 {
                        // It has no content to be as tall as, and would take all there is.
                        GuiWidget::Component {
                            id,
                            height: None,
                            keys,
                        } => {
                            let component = GuiWidget::Component {
                                id: id.clone(),
                                height: Some(min),
                                keys: keys.clone(),
                            };
                            widget(ui, &component, cx);
                        }
                        w => widget(ui, w, cx),
                    }
                });
                taken[i] = r.response.rect.height();
                if taken[i] < min {
                    ui.add_space((min - taken[i] - gap).max(0.0));
                }
            } else {
                // Never squeezed to nothing: the pane around this column scrolls instead.
                let h = if matches!(sizes[i], Size::Fill(_)) {
                    lens[i].max(FILL_MIN_HEIGHT)
                } else {
                    lens[i]
                };
                pane(ui, Vec2::new(avail.x, h), &c.0, cx);
            }
        }
    });
    let settled = known.is_some_and(|k| k.iter().zip(&taken).all(|(a, b)| (a - b).abs() < 0.5));
    if !settled {
        ui.data_mut(|d| d.insert_temp(id, taken));
        ui.ctx()
            .request_discard("a column's fixed children changed height");
    }
}

fn split(ui: &mut Ui, dir: Dir, ratio: f32, a: &GuiWidget, b: &GuiWidget, cx: &mut Cx<'_>) {
    let r = ratio.clamp(0.0, 1.0);
    let room = ui.available_size();
    let dir = if room.x < SPLIT_MIN_WIDTH && room.y > STACK_MIN_HEIGHT {
        Dir::V
    } else {
        dir
    };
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

/// A check box: a rounded square, filled green with a tick when on, outlined when off; the
/// label is part of what can be clicked.
fn check_box(ui: &mut Ui, on: &mut bool, label: &str) -> egui::Response {
    ui.add(c::Checkbox::new(on, label))
}

fn markdown(ui: &mut Ui, text: &str) {
    type Cache = std::sync::Arc<std::sync::Mutex<egui_commonmark::CommonMarkCache>>;
    let id = egui::Id::unique("scripted-markdown-cache");
    let cache: Cache = ui.data_mut(|d| d.get_temp_mut_or_default::<Cache>(id).clone());
    if let Ok(mut c) = cache.lock() {
        egui_commonmark::CommonMarkViewer::new().show(ui, &mut c, text);
    }
}

/// The key bar: the package's keys, then the highlighted item's, each behind its name when
/// both are there. What does not fit collapses into a menu that lists every key. The global
/// keys are the window's: its header lists them.
pub fn hints(ui: &mut Ui, frame: &Frame, only: Option<Scope>) {
    let of = |s: Scope| -> Vec<&vett_view::KeyHelp> {
        let shown = only.is_none_or(|o| o == s);
        let keys = frame.keys.iter().filter(|k| shown && k.scope == s);
        keys.collect()
    };
    let (package, item) = (of(Scope::Package), of(Scope::Item));
    let named = !package.is_empty() && !item.is_empty();
    let mut items = Vec::new();
    for (s, keys) in [(Scope::Package, package), (Scope::Item, item)] {
        if named {
            items.push(Action::Name(scope_name(frame, s)));
        }
        items.extend(keys.into_iter().map(Action::Hint));
    }
    collapsing(ui, &items, 8.0, &mut Vec::new(), Some(frame));
}

/// What a scope is called on screen: the tab's title for its package.
fn scope_name(frame: &Frame, s: Scope) -> &str {
    match s {
        Scope::Global => "Everywhere",
        Scope::Item => "Highlighted item",
        Scope::Package => frame
            .tabs
            .iter()
            .find(|(id, _)| frame.active.as_ref() == Some(id))
            .map_or("This tab", |(_, t)| t.as_str()),
    }
}

/// One item of a row that collapses: a toolbar's button or link, or a key hint.
#[derive(Debug, Clone, Copy)]
enum Action<'a> {
    Button(&'a str, &'a Json, Option<super::widget::ButtonVariant>),
    Link(&'a str, &'a str),
    Hint(&'a vett_view::KeyHelp),
    /// The name of the hints after it.
    Name(&'a str),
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
            GuiWidget::Button {
                label,
                effect,
                variant,
            } => Some(Action::Button(label, effect, *variant)),
            GuiWidget::Link { text, url } => Some(Action::Link(text, url)),
            _ => None,
        })
        .collect();
    collapsing(ui, &items, gap, cx.out, None);
}

fn galley_width(ui: &Ui, t: RichText, style: egui::TextStyle) -> f32 {
    egui::WidgetText::from(t)
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, style)
        .size()
        .x
}

/// The width `a` takes in a row.
fn measure(ui: &Ui, a: Action<'_>) -> f32 {
    match a {
        Action::Button(l, _, v) => action_button(l, v).width(ui),
        Action::Link(t, _) => galley_width(ui, RichText::new(t), egui::TextStyle::Body),
        Action::Hint(k) => {
            (galley_width(
                ui,
                RichText::new(&k.key).monospace(),
                egui::TextStyle::Monospace,
            ) + 10.0)
                .max(20.0)
                + 6.0
                + galley_width(ui, RichText::new(k.short_name()), egui::TextStyle::Body)
                + 8.0
        }
        Action::Name(t) => galley_width(ui, name_text(t), egui::TextStyle::Body) + 4.0,
    }
}

fn name_text(t: &str) -> RichText {
    RichText::new(t).size(12.0).strong().color(theme::text2())
}

/// `items` left to right, measured: those that do not fit move into a trailing [`MORE`]
/// menu, where buttons run the same effects. For hints the menu lists every key of
/// `keys_of` with its full help.
fn collapsing(
    ui: &mut Ui,
    items: &[Action<'_>],
    gap: f32,
    out: &mut Vec<Command>,
    keys_of: Option<&Frame>,
) {
    let avail = ui.available_width();
    let widths: Vec<f32> = items.iter().map(|a| measure(ui, *a) + gap).collect();
    let more_w = galley_width(ui, RichText::new(MORE), egui::TextStyle::Button)
        + 2.0 * ui.spacing().button_padding.x;
    let total: f32 = widths.iter().sum();
    let shown = if total <= avail {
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
    // A name is never left without a hint after it.
    let drawn = match items[..shown].last() {
        Some(Action::Name(_)) => shown - 1,
        _ => shown,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for a in &items[..drawn] {
            draw_action(ui, *a, out, false);
        }
        if shown < items.len() {
            ui.menu_button(MORE, |ui| {
                if let Some(f) = keys_of {
                    key_list(ui, f);
                } else {
                    for a in &items[shown..] {
                        draw_action(ui, *a, out, true);
                    }
                }
            });
        }
    });
}

/// The switcher between the pages of the tab, with the keys that turn them; nothing for a
/// single page.
pub fn page_switcher(ui: &mut Ui, frame: &Frame, out: &mut Vec<Command>) {
    let pages = &frame.pages;
    if pages.pages.is_empty() {
        return;
    }
    let items: Vec<_> = pages
        .pages
        .iter()
        .map(|(_, name)| (name.clone(), None, None))
        .collect();
    ui.add_space(c::space::SM);
    let row = ui.available_rect_before_wrap();
    // One underline per tab: it does not glide across from another tab's pages.
    let id = egui::Id::unique(("page-switcher", &frame.slot));
    let picked = c::segmented(ui, id, &items, Some(pages.shown));
    if let Some((page, _)) = picked.and_then(|i| pages.pages.get(i)) {
        out.push(Command::SelectTab(page.clone()));
    }
    if let Some(keys) = &pages.keys {
        let below = ui.cursor().top();
        let at = egui::Rect::from_min_max(row.left_top(), egui::pos2(row.right(), below));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(at)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                ui.label(
                    RichText::new("switch page")
                        .size(12.0)
                        .color(theme::text3()),
                );
                ui.add(Kbd(keys, false));
            },
        );
    }
}

/// What other packages add to the page, as buttons: the page's own are in its toolbar.
pub fn added_actions(ui: &mut Ui, frame: &Frame, out: &mut Vec<Command>) {
    let mut seen = Vec::new();
    let mut keys = Vec::new();
    for k in frame.keys.iter().filter(|k| k.from.is_some()) {
        if !seen.contains(&(&k.from, k.short_name())) {
            seen.push((&k.from, k.short_name()));
            keys.push(k);
        }
    }
    if keys.is_empty() {
        return;
    }
    ui.add_space(c::space::SM);
    ui.horizontal_wrapped(|ui| {
        for k in keys {
            // One about the row has nothing to do without one.
            let usable = k.scope != Scope::Item || frame.table.cursor.is_some();
            let mut label = k.short_name().to_owned();
            if let Some(first) = label.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            let by = k.added_by().unwrap_or_default();
            let help = format!("{} ({by}, key {})", k.help, k.key);
            let button = ui.add_enabled(usable, action_button(&label, None));
            if button.on_hover_text(help).clicked() {
                out.push(Command::Key(k.key.clone()));
            }
        }
    });
}

/// A toolbar button: small, with the icon and variant its label suggests.
fn action_button(label: &str, v: Option<super::widget::ButtonVariant>) -> Button<'_> {
    Button::new(label)
        .small()
        .icon_opt(c::icon_for_label(label))
        .variant(button_variant(label, v))
}

/// The variant a view asked for, else the one the label suggests.
fn button_variant(label: &str, v: Option<super::widget::ButtonVariant>) -> c::Variant {
    use super::widget::ButtonVariant as B;
    match v {
        Some(B::Primary) => c::Variant::Primary,
        Some(B::Secondary) => c::Variant::Secondary,
        Some(B::Ghost) => c::Variant::Ghost,
        Some(B::Danger) => c::Variant::Danger,
        None => c::variant_for_label(label),
    }
}

fn draw_action(ui: &mut Ui, a: Action<'_>, out: &mut Vec<Command>, in_menu: bool) {
    match a {
        Action::Button(label, effect, v) => {
            let b = action_button(label, v);
            let b = if in_menu {
                b.variant(c::Variant::Ghost).full_width()
            } else {
                b
            };
            if ui.add(b).clicked() {
                out.push(Command::Button(effect.clone()));
                if in_menu {
                    ui.close();
                }
            }
        }
        Action::Link(text, url) => {
            ui.hyperlink_to(RichText::new(text).color(theme::link()), url);
        }
        Action::Name(t) => {
            ui.add_space(4.0);
            ui.label(name_text(t));
        }
        Action::Hint(k) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add(Kbd(&k.key, k.from_view()));
                ui.label(RichText::new(k.short_name()).color(theme::text3()))
                    .on_hover_text(&k.help);
            });
        }
    }
}

/// Every key with its full help, each in at most [`HELP_ROWS`] rows, under what it acts on.
pub fn key_list(ui: &mut Ui, frame: &Frame) {
    egui::ScrollArea::vertical()
        .max_height(ui.ctx().content_rect().height() * 0.7)
        .show(ui, |ui| {
            let own = |s: Scope| {
                let of = |k: &&vett_view::KeyHelp| k.scope == s && k.from.is_none();
                let keys: Vec<_> = frame.keys.iter().filter(of).collect();
                (scope_name(frame, s).to_owned(), keys)
            };
            let mut parts = vec![own(Scope::Item), own(Scope::Package)];
            for k in &frame.keys {
                let Some(by) = k.added_by() else { continue };
                match parts[2..].iter_mut().find(|(name, _)| *name == by) {
                    Some((_, of)) => of.push(k),
                    None => parts.push((by, vec![k])),
                }
            }
            parts.push(own(Scope::Global));
            for (name, keys) in parts {
                if keys.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.label(name_text(&name));
                ui.add_space(4.0);
                egui::Grid::new(("key-list", &name))
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        for k in keys {
                            ui.add(Kbd(&k.key, k.from_view()));
                            ui.scope(|ui| {
                                ui.set_max_width(HELP_WIDTH);
                                ui.add(egui::Label::new(help_job(&k.help)).wrap());
                            });
                            ui.end_row();
                        }
                    });
            }
        });
}

/// A row's right-click menu: what the highlighted item can do. The key picked, if any.
fn item_menu(ui: &mut Ui, keys: &[vett_view::KeyHelp]) -> Option<String> {
    let mut picked = None;
    let mut seen = Vec::new();
    for k in keys.iter().filter(|k| k.scope == Scope::Item) {
        // Two keys for one action are one entry.
        if seen.contains(&k.short_name()) {
            continue;
        }
        seen.push(k.short_name());
        let b = egui::Button::new(k.short_name())
            .shortcut_text(&k.key)
            .min_size(Vec2::new(180.0, 28.0));
        if ui.add(b).on_hover_text(&k.help).clicked() {
            picked = Some(k.key.clone());
            ui.close();
        }
    }
    picked
}

/// `help` wrapped to [`HELP_WIDTH`] in at most [`HELP_ROWS`] rows, cut with `…`.
pub fn help_job(help: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(
        help.to_owned(),
        egui::TextFormat {
            font_id: egui::FontId::proportional(13.0),
            color: theme::text2(),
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
    /// Rows take their tag's tone.
    tint: bool,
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
            // Just outside the cell, which clips to itself.
            let clip = ui
                .clip_rect()
                .expand2(Vec2::new(ui.spacing().item_spacing.x, 0.0));
            ui.painter().with_clip_rect(clip).vline(
                x,
                r.y_range(),
                egui::Stroke::new(1.0, theme::bg3()),
            );
        }
    }
}

#[allow(clippy::too_many_lines, reason = "one table builder")]
fn table(
    ui: &mut Ui,
    keys: Option<&[String]>,
    look: TableLook,
    empty: Option<&str>,
    cx: &mut Cx<'_>,
) {
    let data = &cx.frame.table;
    if let Some(e) = &data.error {
        c::alert(ui, c::Tone::Danger, &format!("refresh failed: {e}"));
        ui.add_space(c::space::SM);
    }
    if data.rows.is_empty() {
        // After a failed refresh the rows are unknown, not none.
        if data.error.is_some() {
            return;
        }
        let text = if data.loading {
            "loading…"
        } else {
            empty.unwrap_or("nothing to show")
        };
        c::empty_state(ui, Icon::Folder, text, None, data.loading);
        return;
    }
    if let Some(rows) = wheel(ui, cx.frame.active.as_ref()) {
        cx.out.push(Command::Wheel(rows));
    }
    let cols = table_columns(data, keys);
    let show_tags = look.tags && data.rows.iter().any(|r| r.tag.is_some());
    let mods = ui.input(|i| i.modifiers);
    let mut clicked = None;
    let mut picked = None;
    let mut open = None;
    let keys_of = &cx.frame.keys;
    let has_menu = keys_of.iter().any(|k| k.scope == Scope::Item);
    // Rows touch, so column lines are unbroken; `rule` draws them, not the resize handles.
    ui.spacing_mut().item_spacing = Vec2::new(12.0, 0.0);
    ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::NONE;
    let sp = ui.spacing().item_spacing.x;
    let tag_w = if show_tags { TAG_WIDTH + sp } else { 0.0 };
    #[allow(clippy::cast_precision_loss, reason = "column counts are small")]
    let gaps = sp * cols.len().saturating_sub(1) as f32;
    // Dragged widths hold until the window's width changes noticeably.
    let room = (ui.available_width() / 40.0).floor() * 40.0;
    let wanted: Vec<Option<f32>> = cols
        .iter()
        .map(|(key, _)| {
            let c = data.columns.iter().find(|c| &c.key == key)?;
            c.width.map(|w| f32::from(w) * CHAR_WIDTH + 10.0)
        })
        .collect();
    let widths = column_widths(&wanted, room - tag_w - gaps);
    let mut builder = TableBuilder::new(ui)
        .id_salt(("scripted-table", &cx.frame.active, &cols, room.to_bits()))
        .striped(false)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(look.layout())
        .auto_shrink([false, false])
        // The cursor leads; a view that glides after it feels late.
        .animate_scrolling(false);
    if show_tags {
        builder = builder.column(TableColumn::initial(TAG_WIDTH).at_least(60.0).clip(true));
    }
    for (i, w) in widths.iter().enumerate() {
        // The last column takes the slack, so rows reach the edge.
        let col = if i + 1 == widths.len() {
            TableColumn::remainder()
        } else {
            TableColumn::initial(*w)
        };
        builder = builder.column(col.at_least(32.0).clip(true));
    }
    if let Some(c) = data.cursor {
        builder = builder.scroll_to_row(c, None);
    }
    builder
        .header(30.0, |mut h| {
            if show_tags {
                h.col(|ui| {
                    ui.label(
                        RichText::new("tag")
                            .size(10.5)
                            .extra_letter_spacing(0.6)
                            .color(theme::text3()),
                    );
                });
            }
            for (i, (_, title)) in cols.iter().enumerate() {
                h.col(|ui| {
                    look.rule(ui, i + usize::from(show_tags));
                    ui.label(
                        RichText::new(title)
                            .size(10.5)
                            .extra_letter_spacing(0.6)
                            .color(theme::text3()),
                    );
                });
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, data.rows.len(), |mut row| {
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
                        if look.tint
                            && let Some(t) = &r.tag
                        {
                            ui.visuals_mut().override_text_color = Some(wire_color(t.tone));
                        }
                        let url = table_cell(ui, r, key, data.selected.contains(&r.id), cx.now);
                        if url.is_some() {
                            open = url;
                        }
                    });
                }
                let resp = row.response();
                if resp.clicked() {
                    clicked = Some((i, mods));
                }
                if has_menu {
                    // The menu acts on this row, or on the selection it is part of.
                    if resp.secondary_clicked() && !data.selected.contains(&r.id) {
                        clicked = Some((i, egui::Modifiers::NONE));
                    }
                    resp.context_menu(|ui| {
                        if let Some(k) = item_menu(ui, keys_of) {
                            picked = Some(k);
                        }
                    });
                }
            });
        });
    if let Some((row, mods)) = clicked {
        cx.out.push(Command::Click {
            row,
            ctrl: mods.ctrl || mods.command,
            shift: mods.shift,
        });
    }
    if let Some(k) = picked {
        cx.out.push(Command::Key(k));
    }
    if let Some(u) = open {
        ui.ctx().open_url(egui::OpenUrl::new_tab(u));
    }
}

/// The rows the wheel turned over the table about to be drawn in `ui`. As in the terminal it
/// moves the cursor, which the view follows, so the table must not scroll by itself too.
fn wheel(ui: &Ui, page: Option<&vett_protocol::TabId>) -> Option<isize> {
    if !ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
        return None;
    }
    let turned: f32 = ui.input_mut(|i| {
        i.smooth_scroll_delta.y = 0.0;
        let rows = |e: &egui::Event| match e {
            // With a modifier it zooms or scrolls sideways.
            egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } if modifiers.is_none() => Some(match unit {
                egui::MouseWheelUnit::Line => -delta.y,
                egui::MouseWheelUnit::Point => -delta.y / ROW_HEIGHT,
                egui::MouseWheelUnit::Page => -delta.y * WHEEL_PAGE,
            }),
            _ => None,
        };
        i.events.iter().filter_map(rows).sum()
    });
    // A trackpad sends less than a row at a time; what is left over is for this page only.
    let id = egui::Id::unique("table-wheel");
    let left = ui.data(|d| d.get_temp::<(Option<vett_protocol::TabId>, f32)>(id));
    let left = left.filter(|(of, _)| of.as_ref() == page);
    let sum = turned + left.map_or(0.0, |(_, rows)| rows);
    let whole = sum.trunc();
    ui.data_mut(|d| d.insert_temp(id, (page.cloned(), sum - whole)));
    #[allow(clippy::cast_possible_truncation, reason = "a few rows")]
    let rows = whole as isize;
    (rows != 0).then_some(rows)
}

const ROW_HEIGHT: f32 = 34.0;
/// Rows a wheel that counts in pages moves by.
const WHEEL_PAGE: f32 = 10.0;
/// Points per character of a column's declared width, and the tag column's width.
const CHAR_WIDTH: f32 = 7.5;
const TAG_WIDTH: f32 = 110.0;

/// Widths for columns in `room` points: a declared width is kept while the columns without
/// one get at least [`FLEX_MIN`] each; those share what is left.
fn column_widths(wanted: &[Option<f32>], room: f32) -> Vec<f32> {
    const FLEX_MIN: f32 = 140.0;
    #[allow(clippy::cast_precision_loss, reason = "column counts are small")]
    let flex = wanted.iter().filter(|w| w.is_none()).count() as f32;
    let fixed: f32 = wanted.iter().flatten().sum();
    let scale = if fixed <= 0.0 {
        1.0
    } else if flex > 0.0 {
        ((room - flex * FLEX_MIN) / fixed).clamp(0.4, 1.0)
    } else {
        (room / fixed).max(0.4)
    };
    let share = ((room - fixed * scale) / flex.max(1.0)).max(60.0);
    wanted
        .iter()
        .map(|w| w.map_or(share, |w| w * scale))
        .collect()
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

/// Draws one cell: the link it opened, if any. Clicks elsewhere are the row's.
fn table_cell(
    ui: &mut Ui,
    row: &vett_protocol::Row,
    key: &str,
    selected: bool,
    now: jiff::Timestamp,
) -> Option<String> {
    let c = row
        .cells
        .get(key)
        .map(|v| format::cell(v, now))
        .unwrap_or_default();
    let mut open = None;
    let resp = if c.badge {
        badge(ui, &c.text, c.tone)
    } else if let Some(url) = &c.url {
        let l = ui.link(RichText::new(&c.text).color(theme::link()));
        if l.clicked() {
            open = Some(url.clone());
        }
        l
    } else {
        let mut label = RichText::new(&c.text);
        if let Some(s) = row.styles.get(key) {
            if let Some(t) = s.tone {
                label = label.color(wire_color(t));
            }
            if s.bold {
                label = label.strong();
            }
            if s.dim {
                label = label.weak();
            }
            if s.italic {
                label = label.italics();
            }
        }
        if selected {
            label = label.color(theme::accent());
        }
        ui.add(egui::Label::new(label).selectable(false))
    };
    if let Some(h) = &c.hover {
        let _ = resp.on_hover_text(h);
    }
    open
}

/// The longest option, in chars, that shares its line with others.
const SHORT_OPTION: usize = 28;

/// Whether ctrl+enter (or cmd+enter) was just pressed.
fn sends(ui: &Ui) -> bool {
    let send = |e: &egui::Event| {
        matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: false, modifiers, .. }
            if modifiers.ctrl || modifiers.command)
    };
    ui.input(|i| i.events.iter().any(send))
}

#[allow(clippy::too_many_lines, reason = "one arm per field kind")]
fn form(ui: &mut Ui, id: &str, fields: &[Field], submit: &Submit, cx: &mut Cx<'_>) {
    let values = cx.frame.forms.get(id).cloned().unwrap_or_default();
    let busy = cx.frame.busy_forms.get(id);
    // Whether a field of it has the keys; a dialog's form has them anyway.
    let mut typing = ui.layer_id().order != egui::Order::Background;
    ui.push_id(("form", id), |ui| {
        if busy.is_some() {
            ui.disable();
        }
        ui.set_max_width(520.0_f32.min(ui.available_width()));
        {
            for f in fields {
                let label = if f.required.unwrap_or(false) {
                    format!("{} *", f.label)
                } else {
                    f.label.clone()
                };
                if f.kind != FieldKind::Check {
                    ui.label(RichText::new(&label).size(12.5).color(theme::text2()));
                    ui.add_space(2.0);
                }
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
                    FieldKind::Text | FieldKind::Area | FieldKind::Secret => {
                        let buf = cx.forms.text.entry(k).or_default();
                        let w = ui.available_width();
                        let field = if f.kind == FieldKind::Area {
                            c::text_area(ui, buf)
                        } else {
                            c::text_field(ui, buf, "", f.kind == FieldKind::Secret, w)
                        };
                        typing |= field.has_focus() || field.lost_focus();
                        if field.changed() {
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
                        let w = ui.available_width();
                        // An option may be the empty text.
                        let name = |o: &str| if o.is_empty() { "–" } else { o }.to_owned();
                        c::select(("form-select", id, &f.key), &name(&cur), w).show_ui(ui, |ui| {
                            for o in f.options.iter().flatten() {
                                if ui.selectable_label(*o == cur, name(o)).clicked() {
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
                        if check_box(ui, &mut b, &label).changed() {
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
                        // Words share lines; sentences (review comments) have their own.
                        let words = |o: &String| o.chars().count() <= SHORT_OPTION;
                        let layout = if f.options.iter().flatten().all(words) {
                            Layout::left_to_right(Align::Center).with_main_wrap(true)
                        } else {
                            Layout::top_down(Align::Min)
                        };
                        let size = Vec2::new(ui.available_width(), 0.0);
                        ui.allocate_ui_with_layout(size, layout, |ui| {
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
                ui.add_space(c::space::MD);
            }
        }
    });
    if let Some(e) = cx.frame.form_errors.get(id) {
        c::alert(ui, c::Tone::Danger, e);
        ui.add_space(c::space::SM);
    }
    if let Some(progress) = busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(progress).color(theme::text2()));
        });
        return;
    }
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, theme::line());
    ui.add_space(c::space::SM);
    let clicked = ui
        .horizontal(|ui| {
            let button = ui.add(Button::primary(&submit.label).icon(Icon::Check));
            ui.add(c::Kbd("Ctrl+Enter", false));
            button.clicked()
        })
        .inner;
    // Not under a question this form's action raised.
    let asked = cx.frame.confirm.is_some() || cx.frame.overlay.is_some();
    if clicked || (typing && !asked && sends(ui)) {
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

    /// A page of a component over a text, with the rows or points it gives the component.
    fn below_a_component(len: u16) -> f32 {
        let mut f = frame_with(
            &json!({ "type": "col", "sizes": [{ "len": len }, { "fill": 1 }],
            "children": [{ "type": "component", "id": "cards" }, { "type": "text", "text": "projects" }] }),
        );
        let (tx, _events) = tokio::sync::mpsc::unbounded_channel();
        let never: vett_view::Ask = std::sync::Arc::new(|_| Box::pin(std::future::pending()));
        f.components = Some(vett_view::Components::new(
            vett_api::Surface::Gui,
            tx,
            never,
        ));
        f.active = Some("t".into());
        find(&f, "projects").y
    }

    /// It took all there was, and pushed the page below it out of the window.
    #[test]
    fn a_component_takes_the_height_its_column_gives_it() {
        let (small, large) = (below_a_component(60), below_a_component(112));
        assert!((60.0..100.0).contains(&small), "{small}");
        assert!((large - small - 52.0).abs() < 1.0, "{small} {large}");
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
            { "type": "list", "items": [{ "text": "item-1", "badge": "b1" }, { "text": "item-2" }], "cursor": 2 },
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
                scope: vett_view::Scope::Package,
                from: None,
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
            "item-1",
            "b1",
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

    fn ctrl_enter() -> egui::RawInput {
        let modifiers = egui::Modifiers::CTRL;
        egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(modifiers),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn ctrl_enter_sends_the_form_of_a_dialog() {
        let mut f = form_frame();
        let send = [Command::FormSubmit {
            form: "new".into(),
            action: "create".into(),
            args: json!({ "kind": "task" }),
        }];
        // In a page it needs a field of the form to have the keys.
        assert_eq!(draw(&f, ctrl_enter()).1, []);
        let title = find(&f, "Title *") + Vec2::new(0.0, 26.0);
        let mut typing = click_at(title, egui::Modifiers::NONE);
        typing.events.extend(ctrl_enter().events);
        assert_eq!(draw(&f, typing).1, send);

        let Body::Tree(form) = &f.body else { panic!() };
        let form = form.clone();
        f.body = Body::Tree(GuiWidget::Overlay {
            child: Node(Box::new(GuiWidget::Spacer { size: None })),
            top: Node(Box::new(form)),
            width: None,
            height: None,
            title: Some("New".into()),
        });
        let (texts, out, _) = draw(&f, ctrl_enter());
        assert_eq!(out, send);
        assert!(has(&texts, "Ctrl+Enter"), "{texts:?}");
        // Not again while it runs, nor under a question it raised.
        f.busy_forms
            .insert("new".into(), "create: in progress…".into());
        assert_eq!(draw(&f, ctrl_enter()).1, []);
        f.busy_forms.clear();
        f.overlay = Some(crate::scripted::shell::Overlay::Help(Vec::new()));
        assert_eq!(draw(&f, ctrl_enter()).1, []);
    }

    #[test]
    fn an_area_shows_its_lines() {
        let mut f = frame_with(&json!({ "type": "form", "id": "f", "fields": [
            { "key": "body", "label": "Notes", "kind": "area" }],
            "submit": { "label": "Go", "action": "go" } }));
        let body = json!("## Fixes\n- one");
        f.forms.insert(
            "f".into(),
            serde_json::Map::from_iter([("body".to_owned(), body)]),
        );
        let (texts, out, _) = draw(&f, egui::RawInput::default());
        assert!(has(&texts, "## Fixes\n- one"), "{texts:?}");
        assert_eq!(out, []);
    }

    /// Review comments are sentences: each has its own line, inside the dialog.
    #[test]
    fn long_options_go_below_each_other_and_wrap() {
        let long = |c: char| format!("src/{c}.rs:3 major: {}", "words ".repeat(60));
        let options = [long('a'), long('b')];
        let f = frame_with(&json!({ "type": "form", "id": "f", "fields": [
            { "key": "include", "label": "Comments", "kind": "multi", "options": options }],
            "submit": { "label": "Save", "action": "save" } }));
        let (a, b) = (find(&f, "src/a.rs"), find(&f, "src/b.rs"));
        assert!(a.y + 20.0 < b.y, "{a:?} {b:?}");
        assert!(
            a.x < screen().width() && b.x < screen().width(),
            "{a:?} {b:?}"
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
    fn column_widths_fill_the_room_and_favour_flexible_columns() {
        // Declared widths are kept when there is room; the open column takes the rest.
        assert_eq!(
            column_widths(&[Some(100.0), None, Some(50.0)], 600.0),
            [100.0, 450.0, 50.0]
        );
        // Tight: declared widths shrink so the open column stays readable.
        let w = column_widths(&[Some(200.0), None, Some(200.0)], 400.0);
        assert!((w[1] - 140.0).abs() < 0.1, "{w:?}");
        assert!((w.iter().sum::<f32>() - 400.0).abs() < 0.1, "{w:?}");
        // No open column: they stretch together.
        assert_eq!(
            column_widths(&[Some(50.0), Some(50.0)], 300.0),
            [150.0, 150.0]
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

    fn wheel_at(pos: egui::Pos2, unit: egui::MouseWheelUnit, y: f32) -> egui::RawInput {
        egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::MouseWheel {
                    unit,
                    delta: egui::vec2(0.0, y),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn the_wheel_over_a_table_moves_the_highlight() {
        use egui::MouseWheelUnit::{Line, Point};
        let f = table_frame();
        let on = find(&f, "Name") + egui::vec2(0.0, 40.0);
        for (unit, y, rows) in [
            (Line, -1.0, Some(1)),
            (Line, 2.0, Some(-2)),
            (Point, -70.0, Some(2)),
            // Not a whole row yet.
            (Point, -5.0, None),
        ] {
            let (_, out, _) = draw(&f, wheel_at(on, unit, y));
            let wanted: Vec<_> = rows.map(Command::Wheel).into_iter().collect();
            assert_eq!(out, wanted, "{unit:?} {y}");
        }
        let (_, out, _) = draw(&f, wheel_at(egui::pos2(-50.0, -50.0), Line, -1.0));
        assert_eq!(out, [], "elsewhere");
    }

    /// What `frames` send, drawn one after another in one window.
    fn draw_each(frames: Vec<(&Frame, egui::RawInput)>) -> Vec<Vec<Command>> {
        let ctx = egui::Context::default();
        let mut forms = FormBuffers::default();
        let quiet = frames.first().map(|(f, _)| (*f, egui::RawInput::default()));
        let mut sent = Vec::new();
        for (frame, input) in quiet.into_iter().chain(frames) {
            forms.sync(frame);
            let mut out = Vec::new();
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
            sent.push(out);
        }
        sent.split_off(1)
    }

    #[test]
    fn a_trackpads_small_steps_add_up_in_both_directions() {
        use egui::MouseWheelUnit::{Page, Point};
        let f = table_frame();
        let on = find(&f, "Name") + egui::vec2(0.0, 40.0);
        let turn = |steps: &[f32]| -> Vec<isize> {
            let frames = steps.iter().map(|y| (&f, wheel_at(on, Point, *y)));
            let sent = draw_each(frames.collect());
            let rows = sent.iter().map(|out| match out[..] {
                [] => 0,
                [Command::Wheel(n)] => n,
                _ => panic!("{out:?}"),
            });
            rows.collect()
        };
        assert_eq!(turn(&[-20.0, -20.0, -20.0, -20.0]), [0, 1, 0, 1]);
        assert_eq!(
            turn(&[-20.0, 20.0, 20.0, 20.0]),
            [0, 0, 0, -1],
            "turned back"
        );
        let sent = draw_each(vec![(&f, wheel_at(on, Page, -1.0))]);
        assert_eq!(sent, [[Command::Wheel(10)]]);
    }

    #[test]
    fn what_the_wheel_left_over_stays_with_its_page() {
        use egui::MouseWheelUnit::Point;
        let [mut one, mut two] = [table_frame(), table_frame()];
        one.active = Some("one".into());
        two.active = Some("two".into());
        let on = find(&one, "Name") + egui::vec2(0.0, 40.0);
        let sent = draw_each(vec![
            (&one, wheel_at(on, Point, -30.0)),
            (&two, wheel_at(on, Point, -30.0)),
        ]);
        assert_eq!(sent, [[], []]);
    }

    #[test]
    fn the_wheel_with_a_modifier_is_not_for_the_table() {
        let f = table_frame();
        let on = find(&f, "Name") + egui::vec2(0.0, 40.0);
        for held in [egui::Modifiers::CTRL, egui::Modifiers::SHIFT] {
            let mut input = wheel_at(on, egui::MouseWheelUnit::Line, -1.0);
            for e in &mut input.events {
                if let egui::Event::MouseWheel { modifiers, .. } = e {
                    *modifiers = held;
                }
            }
            assert_eq!(draw_each(vec![(&f, input)]), [[]], "{held:?}");
        }
    }

    #[test]
    fn the_wheel_turns_the_table_under_it_and_only_there() {
        let body = json!({ "type": "split", "dir": "h", "ratio": 0.5,
            "a": { "type": "table" },
            "b": { "type": "scroll", "child": { "type": "text", "text": "the side" } } });
        let f = Frame {
            table: table_frame().table,
            ..frame_with(&body)
        };
        let line = |at| wheel_at(at, egui::MouseWheelUnit::Line, -1.0);
        let on = find(&f, "Name") + egui::vec2(0.0, 40.0);
        assert_eq!(draw_each(vec![(&f, line(on))]), [[Command::Wheel(1)]]);
        assert_eq!(draw_each(vec![(&f, line(find(&f, "the side")))]), [[]]);
    }

    #[test]
    fn a_busy_form_says_so_and_cannot_be_sent() {
        let form = json!({ "type": "form", "id": "f",
            "fields": [{ "key": "on", "label": "Draft", "kind": "check" }],
            "submit": { "label": "Start", "action": "go" } });
        let mut f = frame_with(&form);
        let (send, tick) = (find(&f, "Start"), find(&f, "Draft"));
        let (_, out, _) = draw(&f, click_at(tick, egui::Modifiers::NONE));
        assert_eq!(out.len(), 1, "{out:?}");
        f.busy_forms.insert("f".into(), "go: in progress…".into());
        for at in [send, tick] {
            let (text, out, _) = draw(&f, click_at(at, egui::Modifiers::NONE));
            assert!(text.iter().any(|t| t == "go: in progress…"), "{text:?}");
            assert!(!text.iter().any(|t| t == "Start"), "{text:?}");
            assert_eq!(out, []);
        }
    }
}
