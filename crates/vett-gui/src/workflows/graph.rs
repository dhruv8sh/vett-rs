//! The graph: steps as cards in columns, each after all it needs, and lines between them. It
//! is dragged and zoomed like a map; when it may be changed, so are its cards, and a line is
//! drawn from the port of one to another.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
    pos2, vec2,
};
use vett_api::workflow::{
    AssignmentDto, GraphDto, LiveDto, NodeKind, NodeRunDto, NodeState, WorkflowNodeDto, levels,
};

use crate::components::{self as c, Tone};
use crate::icons::{self, Icon};
use crate::theme;

/// A card, in points at a zoom of 1.
const CARD: Vec2 = vec2(232.0, 92.0);
const GAP: Vec2 = vec2(76.0, 34.0);
/// Steps that wait for each other have no order: this many are put in a column.
const STUCK_ROWS: usize = 4;
const ZOOM: std::ops::RangeInclusive<f32> = 0.25..=2.0;
/// The smallest zoom at which a card is easy to read. A graph too large for it is not all in
/// view unless the person asks.
const READABLE: f32 = 0.8;
const PORT: f32 = 6.0;

/// Where the person looks.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    /// The place of the graph's origin in the area.
    pan: Vec2,
    zoom: f32,
    /// By its place in the graph: ids may be wrong, or there twice.
    pub selected: Option<usize>,
    /// The step a line is being drawn from.
    from: Option<usize>,
    /// It is to be brought into view.
    fit: bool,
    /// The smallest zoom to do that at.
    floor: f32,
    /// The person moved or zoomed it: it stays so when the area changes.
    moved: bool,
    /// The area it was last placed in.
    area: Vec2,
}

impl Default for View {
    fn default() -> Self {
        Self {
            pan: Vec2::ZERO,
            zoom: 1.0,
            selected: None,
            from: None,
            fit: true,
            floor: READABLE,
            moved: false,
            area: Vec2::ZERO,
        }
    }
}

/// What is drawn.
pub struct Look<'a> {
    pub graph: &'a GraphDto,
    /// How the steps are doing; none for a graph that does not run.
    pub states: Option<&'a BTreeMap<String, NodeRunDto>>,
    /// What the steps at work are doing, by id.
    pub live: &'a BTreeMap<String, LiveDto>,
    pub problems: &'a [(Option<String>, String)],
    pub editable: bool,
}

/// What the person did to it.
#[derive(Debug, Clone, PartialEq)]
pub enum Did {
    Move(usize, (f32, f32)),
    /// `to` needs `from`.
    Connect {
        from: usize,
        to: usize,
    },
    Disconnect {
        from: usize,
        to: usize,
    },
}

/// As [`state`]; one a person let pass is told from one that passed.
pub fn told_state(s: NodeState, by_hand: bool) -> (&'static str, Tone, Icon) {
    if by_hand && s == NodeState::Passed {
        return ("Passed by you", Tone::Warning, Icon::User);
    }
    state(s)
}

/// The state in a word, its colour and its icon.
pub fn state(s: NodeState) -> (&'static str, Tone, Icon) {
    match s {
        NodeState::Pending => ("Pending", Tone::Neutral, Icon::Dot),
        NodeState::Running => ("Running", Tone::Info, Icon::Play),
        NodeState::Verifying => ("Verifying", Tone::Info, Icon::Review),
        NodeState::Waiting => ("Waiting for you", Tone::Warning, Icon::User),
        NodeState::Passed => ("Passed", Tone::Success, Icon::Check),
        NodeState::Failed => ("Failed", Tone::Danger, Icon::Close),
        NodeState::Skipped => ("Skipped", Tone::Neutral, Icon::Expand),
    }
}

pub fn kind(k: NodeKind) -> (&'static str, Icon) {
    match k {
        NodeKind::Agent => ("Agent", Icon::Terminal),
        NodeKind::Check => ("Check", Icon::Build),
        NodeKind::Approval => ("Your call", Icon::User),
    }
}

/// `claude · opus · high`, or where it comes from when nothing is named.
pub fn assigned(a: Option<&AssignmentDto>) -> String {
    let Some(a) = a else {
        return "project's settings".to_owned();
    };
    let profile = a.profile.as_ref().map(|p| format!("profile {p}"));
    let named = [&a.agent, &a.model, &a.effort, &profile];
    let named: Vec<&str> = named.into_iter().flatten().map(String::as_str).collect();
    if named.is_empty() {
        return "project's settings".to_owned();
    }
    named.join(" · ")
}

/// The top left corner of every card: where a person put it, else its column's next row.
#[allow(clippy::cast_precision_loss, reason = "a few dozen steps")]
pub fn places(graph: &GraphDto) -> Vec<Pos2> {
    let mut columns = match levels(graph) {
        Ok(columns) => columns,
        Err(stuck) => {
            // The others keep their columns, and these come after them.
            let is: BTreeSet<&String> = stuck.iter().collect();
            let nodes = graph.nodes.iter().filter(|n| !is.contains(&n.id));
            let nodes = nodes.cloned().collect();
            let mut columns = levels(&GraphDto { nodes }).unwrap_or_default();
            columns.extend(stuck.chunks(STUCK_ROWS).map(<[String]>::to_vec));
            columns
        }
    };
    let mut by_id: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, n) in graph.nodes.iter().enumerate().rev() {
        by_id.entry(&n.id).or_default().push(i);
    }
    let mut out = vec![Pos2::ZERO; graph.nodes.len()];
    for (x, ids) in columns.iter_mut().enumerate() {
        let middle = (ids.len() as f32 - 1.0) / 2.0;
        for (y, id) in ids.iter().enumerate() {
            if let Some(i) = by_id.get_mut(id.as_str()).and_then(Vec::pop) {
                out[i] = pos2(
                    x as f32 * (CARD.x + GAP.x),
                    (y as f32 - middle) * (CARD.y + GAP.y),
                );
            }
        }
    }
    for (n, at) in graph.nodes.iter().zip(&mut out) {
        if let Some((x, y)) = n.at.filter(|(x, y)| x.is_finite() && y.is_finite()) {
            *at = pos2(x, y);
        }
    }
    out
}

/// The lines, as (from, to).
fn lines(graph: &GraphDto) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (to, n) in graph.nodes.iter().enumerate() {
        for need in &n.needs {
            if let Some(from) = graph.nodes.iter().position(|f| f.id == *need) {
                out.push((from, to));
            }
        }
    }
    out
}

impl View {
    fn show_all(&mut self, area: Vec2, places: &[Pos2]) {
        let mut all = Rect::NOTHING;
        for at in places {
            all = all.union(Rect::from_min_size(*at, CARD));
        }
        if places.is_empty() {
            return;
        }
        let all = all.expand(24.0);
        let zoom = (area.x / all.width()).min(area.y / all.height());
        // A few steps are not blown up.
        self.zoom = zoom.clamp(self.floor, 1.0);
        self.pan = area / 2.0 - all.center().to_vec2() * self.zoom;
        // Of one that is too large, the start is seen.
        if all.width() * self.zoom > area.x {
            self.pan.x = -all.left() * self.zoom;
        }
        if all.height() * self.zoom > area.y {
            // The first step, in the middle of its column.
            let first = places.iter().min_by(|a, b| a.x.total_cmp(&b.x));
            let first = first.map_or(0.0, |at| at.y + CARD.y / 2.0);
            self.pan.y = area.y / 2.0 - first * self.zoom;
        }
    }

    /// Moves it no further than it takes to have the card at `place` in view.
    fn reveal(&mut self, area: Vec2, place: Pos2) {
        let edge = 16.0;
        let from = self.pan + place.to_vec2() * self.zoom;
        let to = from + CARD * self.zoom;
        // The start of a card wins when there is no room for all of it.
        let by = |from: f32, to: f32, room: f32| {
            let back = (to + edge - room).max(0.0);
            (edge - (from - back)).max(0.0) - back
        };
        self.pan += vec2(by(from.x, to.x, area.x), by(from.y, to.y, area.y));
    }

    /// Follows the area: the panel of a step takes some of it, and windows change.
    fn place(&mut self, area: Vec2, places: &[Pos2]) {
        let changed = (area - self.area).abs().max_elem() > 0.5;
        let fit = std::mem::take(&mut self.fit);
        if !fit && !changed {
            return;
        }
        self.area = area;
        let chosen = self.selected.and_then(|i| places.get(i));
        if fit {
            self.moved = false;
        }
        // Cards do not jump from under the pointer that chose one.
        if fit || (!self.moved && chosen.is_none()) {
            self.show_all(area, places);
        }
        if let Some(at) = chosen {
            self.reveal(area, *at);
        }
    }

    /// Zooms by `by`, with the point `at` of the area staying where it is.
    fn zoom_at(&mut self, at: Vec2, by: f32) {
        let zoom = (self.zoom * by).clamp(*ZOOM.start(), *ZOOM.end());
        self.pan = at - (at - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
        self.moved = true;
    }

    pub fn fit(&mut self) {
        (self.fit, self.floor) = (true, READABLE);
    }

    /// The buttons that zoom.
    pub fn buttons(&mut self, ui: &mut Ui, area: Vec2) {
        if ui.add(c::Button::ghost("−").small()).clicked() {
            self.zoom_at(area / 2.0, 0.8);
        }
        let percent = format!("{:.0}%", self.zoom * 100.0);
        ui.label(
            egui::RichText::new(percent)
                .size(12.0)
                .color(theme::text3()),
        );
        if ui.add(c::Button::ghost("+").small()).clicked() {
            self.zoom_at(area / 2.0, 1.25);
        }
        let all = ui.add(c::Button::ghost("Show all").small());
        if all.clicked() {
            (self.fit, self.floor) = (true, *ZOOM.start());
            self.selected = None;
        }
    }
}

/// One line of text, cut to `width`.
fn line(
    ui: &Ui,
    text: String,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    ui.painter().layout_job(job)
}

/// Draws `look` in all the room there is.
#[allow(clippy::too_many_lines)]
pub fn show(ui: &mut Ui, view: &mut View, look: &Look) -> Vec<Did> {
    let mut did = Vec::new();
    let (area, back) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    if !ui.is_rect_visible(area) {
        return did;
    }
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
    let ui = &mut ui;
    ui.set_clip_rect(area.intersect(ui.clip_rect()));
    ui.painter()
        .rect_filled(area, f32::from(theme::R_CARD), theme::bg0());

    let places = places(look.graph);
    if view.selected.is_some_and(|i| i >= places.len()) {
        view.selected = None;
    }
    if view.from.is_some_and(|i| i >= places.len()) {
        view.from = None;
    }
    // A card that is being dragged stays under the pointer.
    if !ui.input(|i| i.pointer.primary_down()) {
        view.place(area.size(), &places);
    }
    let pointer = ui.input(|i| i.pointer.hover_pos());
    if let Some(at) = pointer.filter(|_| ui.rect_contains_pointer(area)) {
        let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta()));
        if (zoom - 1.0).abs() > f32::EPSILON {
            view.zoom_at(at - area.min, zoom);
        } else {
            view.pan += scroll;
            view.moved |= scroll != Vec2::ZERO;
        }
    }
    if back.dragged() {
        view.pan += back.drag_delta();
        view.moved = true;
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    if back.clicked() {
        view.selected = None;
    }

    let on_screen = |at: Pos2| area.min + view.pan + at.to_vec2() * view.zoom;
    let cards: Vec<Rect> = places
        .iter()
        .map(|at| Rect::from_min_size(on_screen(*at), CARD * view.zoom))
        .collect();
    let of = |i: usize| look.states.map(|s| state_of(s, &look.graph.nodes[i]));

    for (from, to) in lines(look.graph) {
        let passed = matches!(of(from), Some(NodeState::Passed | NodeState::Skipped));
        let near = view.selected == Some(from) || view.selected == Some(to);
        let color = match (near, passed) {
            (true, _) => theme::accent(),
            (_, true) => theme::green().gamma_multiply(0.7),
            _ => theme::text3(),
        };
        let (a, b) = (cards[from].right_center(), cards[to].left_center());
        curve(ui, a, b, color, view.zoom);
        if look.editable {
            let middle = a + (b - a) / 2.0;
            let r = Rect::from_center_size(middle, Vec2::splat(16.0));
            let id = ui.scope_id().with(("cut", from, to));
            let cut = ui
                .interact(r, id, Sense::click())
                .on_hover_text("Disconnect")
                .on_hover_cursor(CursorIcon::PointingHand);
            let hot = cut.hovered();
            let color = if hot { theme::red() } else { theme::text3() };
            ui.painter().circle_filled(middle, 7.0, theme::bg2());
            icons::paint(ui.painter(), r.shrink(4.5), Icon::Close, color);
            if cut.clicked() {
                did.push(Did::Disconnect { from, to });
            }
        }
    }

    for (i, n) in look.graph.nodes.iter().enumerate() {
        let Some(redo) = &n.redo else { continue };
        let to = look.graph.nodes.iter().position(|o| o.id == redo.step);
        if let Some(to) = to.filter(|to| *to != i) {
            let near = view.selected == Some(i) || view.selected == Some(to);
            let color = if near {
                theme::accent()
            } else {
                theme::yellow()
            };
            loop_back(ui, cards[i], cards[to], redo.times, color, view.zoom);
        }
    }

    for (i, (n, card)) in look.graph.nodes.iter().zip(&cards).enumerate() {
        let sense = if look.editable {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let resp = ui
            .interact(*card, ui.scope_id().with(("card", i)), sense)
            .on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, view.selected == Some(i), &n.title)
        });
        if resp.clicked() || resp.drag_started() {
            view.selected = Some(i);
        }
        if resp.dragged() {
            let to = places[i] + resp.drag_delta() / view.zoom;
            did.push(Did::Move(i, (to.x, to.y)));
        }
        let mine = look
            .problems
            .iter()
            .filter(|(id, _)| id.as_ref() == Some(&n.id));
        let problems: Vec<&str> = mine.map(|(_, why)| why.as_str()).collect();
        let drawn = Drawn {
            n,
            state: of(i),
            live: look.live.get(&n.id).filter(|_| of(i).is_some_and(runs)),
            rounds: look
                .states
                .and_then(|s| s.get(&n.id))
                .map_or(0, |r| r.rounds),
            by_hand: look
                .states
                .and_then(|s| s.get(&n.id))
                .is_some_and(|r| r.by_hand),
            problems: &problems,
            selected: view.selected == Some(i),
            hovered: resp.hovered(),
        };
        draw(ui, *card, view.zoom, &drawn);
        if look.editable {
            let at = card.right_center();
            let r = Rect::from_center_size(at, Vec2::splat(18.0));
            let port = ui
                .interact(r, ui.scope_id().with(("port", i)), Sense::drag())
                .on_hover_text("Drag to the step that comes after this one")
                .on_hover_cursor(CursorIcon::Crosshair);
            let hot = port.hovered() || view.from == Some(i);
            let color = if hot { theme::accent() } else { theme::text3() };
            ui.painter().circle_filled(at, PORT, theme::bg2());
            ui.painter()
                .circle_stroke(at, PORT, Stroke::new(1.5, color));
            if port.drag_started() {
                view.from = Some(i);
            }
        }
    }

    if let Some(from) = view.from {
        let to = pointer.and_then(|p| cards.iter().position(|r| r.expand(PORT).contains(p)));
        let to = to.filter(|to| *to != from);
        if let Some(p) = pointer {
            curve(
                ui,
                cards[from].right_center(),
                p,
                theme::accent(),
                view.zoom,
            );
        }
        if let Some(to) = to {
            let stroke = Stroke::new(2.0, theme::accent());
            let r = cards[to].expand(3.0);
            ui.painter()
                .rect_stroke(r, f32::from(theme::R_CARD), stroke, StrokeKind::Outside);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            view.from = None;
            did.extend(to.map(|to| Did::Connect { from, to }));
        }
    }
    did
}

/// An agent or a command is at work on it.
pub fn runs(s: NodeState) -> bool {
    matches!(s, NodeState::Running | NodeState::Verifying)
}

/// One that is missing is pending.
pub fn state_of(states: &BTreeMap<String, NodeRunDto>, n: &WorkflowNodeDto) -> NodeState {
    states.get(&n.id).map(|r| r.state).unwrap_or_default()
}

/// A line from `a` to `b` with a head at `b`.
fn curve(ui: &Ui, a: Pos2, b: Pos2, color: Color32, zoom: f32) {
    let bend = ((b.x - a.x).abs() / 2.0).max(36.0 * zoom);
    let points = [a, a + vec2(bend, 0.0), b - vec2(bend, 0.0), b];
    let stroke = Stroke::new((1.8 * zoom).max(1.0), color);
    let shape = egui::epaint::CubicBezierShape::from_points_stroke(
        points,
        false,
        Color32::TRANSPARENT,
        stroke,
    );
    ui.painter().add(shape);
    let k = (6.0 * zoom).max(3.5);
    let head = vec![b, b + vec2(-k * 1.4, -k), b + vec2(-k * 1.4, k)];
    let head = egui::Shape::convex_polygon(head, color, Stroke::NONE);
    ui.painter().add(head);
}

/// The way back of a loop: dashed, below the cards, with how often it is taken.
fn loop_back(ui: &Ui, from: Rect, to: Rect, times: u32, color: Color32, zoom: f32) {
    let (a, b) = (from.center_bottom(), to.center_bottom());
    let deep = a.y.max(b.y) + (30.0 + (a.x - b.x).abs() / zoom.max(0.1) * 0.06) * zoom;
    // Its lowest point is three quarters of the way to its handles.
    let handle = |p: Pos2| pos2(p.x, p.y + (deep - p.y) / 0.75);
    let shape = egui::epaint::CubicBezierShape::from_points_stroke(
        [a, handle(a), handle(b), b],
        false,
        Color32::TRANSPARENT,
        Stroke::NONE,
    );
    let line = shape.flatten(Some(0.5));
    let stroke = Stroke::new((1.6 * zoom).max(1.0), color);
    let dash = (6.0 * zoom).max(3.0);
    ui.painter()
        .extend(egui::Shape::dashed_line(&line, stroke, dash, dash * 0.7));
    let k = (6.0 * zoom).max(3.5);
    let head = vec![b, b + vec2(-k, k * 1.4), b + vec2(k, k * 1.4)];
    ui.painter()
        .add(egui::Shape::convex_polygon(head, color, Stroke::NONE));
    let text = format!("up to {times}×");
    let label = line_of(ui, text, theme::ui_font(11.0 * zoom), color);
    let middle = shape.sample(0.5);
    let behind = Rect::from_center_size(middle, label.size()).expand2(vec2(4.0, 1.0));
    ui.painter().rect_filled(behind, 4.0, theme::bg0());
    ui.painter()
        .galley(middle - label.size() / 2.0, label, color);
}

fn line_of(ui: &Ui, text: String, font: FontId, color: Color32) -> std::sync::Arc<egui::Galley> {
    line(ui, text, font, color, f32::INFINITY)
}

struct Drawn<'a> {
    n: &'a WorkflowNodeDto,
    state: Option<NodeState>,
    /// What it is doing, while it runs.
    live: Option<&'a LiveDto>,
    /// How often it sent the work back.
    rounds: u32,
    by_hand: bool,
    problems: &'a [&'a str],
    selected: bool,
    hovered: bool,
}

/// The two lines under the title: who does it, and who looks at the result.
fn told(n: &WorkflowNodeDto) -> (String, String) {
    match n.kind {
        NodeKind::Agent => {
            let verified = match &n.verify_by {
                Some(a) => format!("verified by {}", assigned(Some(a))),
                None => "not verified".to_owned(),
            };
            (assigned(n.run_by.as_ref()), verified)
        }
        NodeKind::Check => {
            // One line: a script's line breaks have no glyph.
            let command = n.command.as_deref().unwrap_or_default();
            let words: Vec<_> = command.split_whitespace().collect();
            (words.join(" "), String::new())
        }
        NodeKind::Approval => ("a person decides".to_owned(), String::new()),
    }
}

fn draw(ui: &Ui, card: Rect, zoom: f32, d: &Drawn) {
    let p = ui.painter();
    let round = f32::from(theme::R_CARD) * zoom;
    let bad = !d.problems.is_empty();
    let tone = match d.state {
        _ if bad => Tone::Danger,
        Some(s) => state(s).1,
        None => Tone::Neutral,
    };
    let fill = if d.hovered || d.selected {
        theme::bg3()
    } else {
        theme::bg2()
    };
    p.rect_filled(card, round, fill);
    if tone != Tone::Neutral {
        p.rect_filled(card, round, tone.soft());
    }
    let border = if d.selected {
        Stroke::new(2.0, theme::accent())
    } else {
        Stroke::new(1.0, tone.border())
    };
    p.rect_stroke(card, round, border, StrokeKind::Inside);

    let pad = 12.0 * zoom;
    let (kind_name, kind_icon) = kind(d.n.kind);
    let icon = Rect::from_min_size(card.min + Vec2::splat(pad), Vec2::splat(15.0 * zoom));
    icons::paint(p, icon, kind_icon, theme::text2());
    let left = icon.right() + 7.0 * zoom;
    let room = card.right() - pad - left;
    let title = match d.n.title.trim() {
        "" => "(no title)",
        t => t,
    };
    let font = FontId::new(13.5 * zoom, theme::bold());
    let title = line(ui, title.to_owned(), font, theme::text(), room);
    p.galley(pos2(left, icon.top() - zoom), title, theme::text());

    let (who, mut verifier) = told(d.n);
    if let Some(latest) = d.live.and_then(|l| l.latest.clone()) {
        verifier = latest;
    }
    let small = theme::ui_font(11.5 * zoom);
    let wide = card.width() - 2.0 * pad;
    let mut top = icon.bottom() + 7.0 * zoom;
    for (text, color) in [(who, theme::text2()), (verifier, theme::text3())] {
        if !text.is_empty() {
            let g = line(ui, text, small.clone(), color, wide);
            p.galley(pos2(card.left() + pad, top), g, color);
        }
        top += 15.0 * zoom;
    }

    // The last line: how it is doing, or what kind it is.
    let (word, color, mark) = match d.state {
        Some(s) => {
            let (word, tone, icon) = told_state(s, d.by_hand);
            let word = match d.live {
                Some(live) => format!("{word} · {}", live.elapsed()),
                None => word.to_owned(),
            };
            (word, tone.fg(), Some(icon))
        }
        None => (kind_name.to_owned(), theme::text3(), None),
    };
    let y = card.bottom() - 11.0 * zoom;
    let mut start = card.left() + pad;
    if let Some(mark) = mark {
        let at = Rect::from_center_size(pos2(start + 6.0 * zoom, y), Vec2::splat(12.0 * zoom));
        icons::paint(p, at, mark, color);
        start += 17.0 * zoom;
    }
    p.text(
        pos2(start, y),
        Align2::LEFT_CENTER,
        word,
        small.clone(),
        color,
    );
    let note = match &d.n.redo {
        _ if d.n.writes => "changes files".to_owned(),
        Some(redo) if d.rounds > 0 => format!("sent back {} of {}", d.rounds, redo.times),
        Some(_) => "sends work back".to_owned(),
        None => String::new(),
    };
    if !note.is_empty() {
        let at = pos2(card.right() - pad, y);
        p.text(
            at,
            Align2::RIGHT_CENTER,
            note,
            small.clone(),
            theme::text3(),
        );
    }
    if let Some(first) = d.problems.first() {
        let more = match d.problems.len() - 1 {
            0 => String::new(),
            n => format!(" (+{n})"),
        };
        let text = format!("{first}{more}");
        let g = line(ui, text, small, theme::red(), card.width());
        p.galley(card.left_bottom() + vec2(2.0, 4.0 * zoom), g, theme::red());
    }
}
