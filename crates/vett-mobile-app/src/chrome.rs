//! A phone's chrome around the pages: the title with search and focus above, the pages of
//! the tab under it, the tabs below, and sheets, toasts and pull to refresh over them.

use std::time::Duration;

use eframe::egui::{self, Align, Align2, Layout, RichText, Sense, Ui, Vec2};
use vett_gui::components as c;
use vett_gui::icons::{self, Icon};
use vett_gui::scripted::cards::MARGIN;
use vett_gui::scripted::focus::focus_dialog;
use vett_gui::scripted::render::{self, Cx, FormBuffers};
use vett_gui::scripted::session::ToUi;
use vett_gui::scripted::shell::{Body, Command, Frame, Level, Overlay, Status, UiEffect};
use vett_gui::theme;
use vett_protocol::TabId;

use crate::link::Link;
use crate::paired::Paired;
use crate::sheet::{TOUCH, row, sheet, title};

/// Tabs in the bar below; with more, the last place is "More".
const BAR: usize = 5;
const TOAST_SECS: u64 = 6;
/// A page there sooner than this shows without a word about loading.
const SAY_LOADING_SECS: f64 = 0.15;
/// How far the page gives before letting go refreshes, in points.
const PULL: f32 = 48.0;
/// How far a finger moves before it is a drag, and how far sideways changes the page.
const SLOP: f32 = 8.0;
const SWIPE: f32 = 70.0;
/// How fast the page goes back to its place, or to the side, in seconds.
const SPRING: f32 = 0.1;
const TURN: f32 = 0.07;
/// How long a page that was swiped away waits for the next before it comes back.
const TURN_SECS: f64 = 1.5;
/// How long the spinner stays after one.
const REFRESHING_SECS: f64 = 1.5;
/// Pages the back button goes back through.
const HISTORY: usize = 20;

/// What the chrome asks of the app.
#[derive(Debug, PartialEq, Eq)]
pub enum Asks {
    /// The pairing screen, and why.
    Pair(Option<String>),
    /// Drop the pairing and what is kept.
    Forget,
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sheet {
    More,
    Diagnostics,
    Forget,
}

/// What a finger on the page does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    /// Moves a page that has nothing to scroll there, so that it gives like one that does.
    Page,
    /// Goes to the page beside it.
    Sideways,
    /// What is under it takes it, such as a list.
    Inside,
}

/// Where a swipe goes.
#[derive(Debug, Clone, PartialEq)]
enum To {
    Page(TabId),
    View { state_key: String, index: usize },
}

/// A page, or the view inside one, on its way to the side.
#[derive(Debug, Default)]
struct Slide {
    /// How far it is to the right of its place.
    by: f32,
    /// It is the view: the rest of the page stays.
    view: bool,
    /// What comes after it, whether from the right, and since when it goes.
    leaves: Option<(To, bool, f64)>,
}

impl Slide {
    /// What came is beside what goes, and goes on in its place.
    fn arrived(&mut self, width: f32) {
        if let Some((_, right, _)) = self.leaves.take() {
            self.by += if right { width } else { -width };
        }
    }

    /// One frame of `dt` seconds later; `true` while it moves.
    fn step(&mut self, width: f32, now: f64, dt: f32) -> bool {
        if let Some((_, _, since)) = &self.leaves
            && now - since > TURN_SECS
        {
            self.leaves = None;
        }
        let goal = match self.leaves {
            Some((_, true, _)) => -width,
            Some((_, false, _)) => width,
            None => 0.0,
        };
        self.by = goal + (self.by - goal) * (-dt.min(0.05) / TURN).exp();
        if self.leaves.is_none() && self.by.abs() < 0.5 {
            self.by = 0.0;
        }
        self.leaves.is_some() || self.by != 0.0
    }
}

/// A finger on the page.
#[derive(Debug, Default)]
struct Pull {
    from: Option<egui::Pos2>,
    drag: Option<Drag>,
    /// How far the page is out of its place; negative is up.
    give: f32,
    /// How far what the finger is on is pulled down, and where its top is.
    pulled: render::Pulled,
    refreshing_until: f64,
    /// The gap the whole page leaves for the mark meanwhile, when that is what was pulled.
    gap: f32,
}

pub struct Phone {
    link: Link,
    who: Option<Paired>,
    /// When what shows without a connection is from.
    synced: Option<jiff::Timestamp>,
    frame: Frame,
    query: String,
    searching: bool,
    focus_search: bool,
    forms: FormBuffers,
    sheet: Option<Sheet>,
    /// The name being typed in the focus dialog.
    group_name: Option<String>,
    body_size: Vec2,
    pull: Pull,
    slide: Slide,
    /// The views inside the page, as last drawn.
    views: Option<render::Views>,
    /// The tab tapped, until the session shows it, and when.
    going: Option<(TabId, f64)>,
    history: Vec<TabId>,
    /// The page the back button went to: not one to come back from.
    returning: Option<TabId>,
    loading_since: Option<f64>,
    asks: Option<Asks>,
    /// The keyboard is up: the bar below makes room.
    pub typing: bool,
}

impl Phone {
    pub fn new(link: Link, who: Option<Paired>, synced: Option<jiff::Timestamp>) -> Self {
        Self {
            link,
            who,
            synced,
            frame: Frame::default(),
            query: String::new(),
            searching: false,
            focus_search: false,
            forms: FormBuffers::default(),
            sheet: None,
            group_name: None,
            body_size: Vec2::ZERO,
            pull: Pull::default(),
            slide: Slide::default(),
            views: None,
            going: None,
            history: Vec::new(),
            returning: None,
            loading_since: None,
            asks: None,
            typing: false,
        }
    }

    pub fn address(&self) -> Option<&str> {
        self.who.as_ref().map(|p| p.endpoint.addr.as_str())
    }

    pub fn resumed(&self) {
        self.link.resumed();
    }

    fn send(&self, c: Command) {
        let _ = self.link.bridge.commands.send(c);
    }

    fn go(&mut self, to: &TabId, now: f64) {
        self.sheet = None;
        self.send(Command::SelectTab(to.clone()));
        if self.frame.active.as_ref() != Some(to) {
            self.going = Some((to.clone(), now));
        }
    }

    /// Closes what is on top, or goes to the page before; `false`: there is neither.
    pub fn back(&mut self) -> bool {
        if self.sheet.take().is_some() {
            return true;
        }
        if self.frame.back {
            self.send(Command::Back);
            return true;
        }
        if std::mem::take(&mut self.searching) {
            return true;
        }
        let Some(tab) = self.history.pop() else {
            return false;
        };
        self.returning = Some(tab.clone());
        self.send(Command::SelectTab(tab));
        true
    }

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(u) = self.link.bridge.updates.try_recv() {
            match u {
                ToUi::Frame(f) => self.take(*f),
                ToUi::Effect(UiEffect::Copy(t)) => ctx.copy_text(t),
                ToUi::Effect(UiEffect::OpenUrl(u)) => ctx.open_url(egui::OpenUrl::new_tab(u)),
                ToUi::Effect(UiEffect::FocusQuery) => self.open_search(),
                ToUi::Effect(UiEffect::ToggleDiagnostics) => self.sheet = Some(Sheet::Diagnostics),
                ToUi::Effect(UiEffect::Quit) => self.asks = Some(Asks::Leave),
                ToUi::Effect(UiEffect::Theme(t)) => theme::configure(ctx, &t),
                // A phone has no terminal, and its launcher opens none.
                ToUi::Terminal(_) => {}
            }
        }
    }

    fn take(&mut self, f: Frame) {
        let switched = f.active != self.frame.active;
        if switched {
            if let Some(old) = self.frame.active.take()
                && self.returning != f.active
            {
                self.history.retain(|t| Some(t) != f.active.as_ref());
                self.history.push(old);
                if self.history.len() > HISTORY {
                    self.history.remove(0);
                }
            }
            self.returning = None;
            self.searching = false;
        }
        if switched || f.query != self.frame.query {
            self.query.clone_from(&f.query);
        }
        if self.frame.status == Status::Connected && f.status != Status::Connected {
            self.synced = Some(jiff::Timestamp::now());
        }
        if self
            .going
            .as_ref()
            .is_some_and(|(to, _)| f.active.as_ref() == Some(to))
        {
            self.going = None;
        }
        if let Some((To::Page(to), ..)) = &self.slide.leaves
            && f.active.as_ref() == Some(to)
        {
            self.slide.arrived(self.body_size.x);
        }
        self.frame = f;
        self.forms.sync(&self.frame);
    }

    fn open_search(&mut self) {
        self.searching = true;
        self.focus_search = true;
    }

    /// Draws the whole screen; `Some` when the app has to do something.
    pub fn show(&mut self, ui: &mut Ui) -> Option<Asks> {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        let now = ctx.input(|i| i.time);
        // A tap the session did not follow (the page is gone) is forgotten.
        if self.going.as_ref().is_some_and(|(_, at)| now - at > 3.0) {
            self.going = None;
        }
        let bar = egui::Frame::new().fill(theme::bg0());
        let top = egui::Frame::new().fill(theme::bg1());
        #[allow(clippy::cast_possible_truncation, reason = "a few points")]
        let margin = MARGIN as i8;
        egui::Panel::top("phone-title")
            .show_separator_line(false)
            .frame(top.inner_margin(egui::Margin::symmetric(margin, 0)))
            .show(ui, |ui| self.header(ui));
        if !self.typing {
            egui::Panel::bottom("phone-tabs")
                .show_separator_line(false)
                .frame(bar)
                .show(ui, |ui| self.tabs(ui, now));
            self.selection(ui);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::bg1())
                    .inner_margin(egui::Margin::symmetric(margin, 10)),
            )
            .show(ui, |ui| self.body(ui, now));
        self.toasts(&ctx);
        self.sheets(&ctx, now);
        self.asks.take()
    }

    // ---- above the page ----

    fn header(&mut self, ui: &mut Ui) {
        let place = Vec2::new(ui.available_width(), 52.0);
        ui.allocate_ui_with_layout(place, Layout::right_to_left(Align::Center), |ui| {
            if self.searching {
                if ui.add(c::Button::ghost("Done")).clicked() {
                    self.searching = false;
                }
                if !self.query.is_empty() && icon_button(ui, Icon::Close, false) {
                    self.query.clear();
                    self.send(Command::SetQuery(String::new()));
                }
                let width = ui.available_width();
                let field = c::text_field(ui, &mut self.query, "Search or filter", false, width);
                if std::mem::take(&mut self.focus_search) {
                    field.request_focus();
                }
                if field.changed() {
                    self.send(Command::SetQuery(self.query.clone()));
                }
                return;
            }
            // Lit while a filter is set, which it shows.
            if icon_button(ui, Icon::Search, !self.query.is_empty()) {
                self.open_search();
            }
            let focused = !self.frame.focus.is_empty();
            if icon_button(ui, Icon::Folder, focused) {
                self.send(Command::OpenFocus);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let slot = self.frame.slot.as_ref();
                let tab = self.frame.tabs.iter().find(|(id, _)| Some(id) == slot);
                let name = tab.map_or("vett", |(_, t)| t.as_str());
                let font = egui::FontId::new(20.0, theme::bold());
                let name = RichText::new(name).font(font).color(theme::text());
                ui.add(egui::Label::new(name).truncate());
            });
        });
        if let Some(on) = self.focus_text() {
            ui.label(RichText::new(on).size(12.5).color(theme::text3()));
            ui.add_space(4.0);
        }
        self.offline(ui);
        self.pages(ui);
        let mut out = Vec::new();
        render::added_actions(ui, &self.frame, &mut out);
        for c in out {
            self.send(c);
        }
        for p in &self.frame.problems {
            c::alert(ui, c::Tone::Warning, p);
            ui.add_space(4.0);
        }
    }

    fn focus_text(&self) -> Option<String> {
        let f = &self.frame;
        match (&f.focus_group, f.focus.as_slice()) {
            (_, []) => None,
            (Some(group), _) => Some(format!("Only {group}")),
            (None, projects) => Some(format!("Only {}", projects.join(", "))),
        }
    }

    /// Says that there is no connection, and since when what shows is.
    fn offline(&mut self, ui: &mut Ui) {
        let Status::Connecting { attempt, error } = &self.frame.status else {
            return;
        };
        // The first attempt is not worth a word.
        if *attempt == 0 && error.is_none() && self.synced.is_none() {
            return;
        }
        if error
            .as_ref()
            .is_some_and(|e| e.contains(vett_api::NOT_PAIRED))
        {
            c::alert(
                ui,
                c::Tone::Danger,
                "The computer does not know this phone any more.",
            );
            let again = c::Button::primary("Pair again").full_width();
            if ui.add(again).clicked() {
                self.asks = Some(Asks::Pair(None));
            }
            ui.add_space(6.0);
            return;
        }
        let what = match self.synced {
            Some(at) => {
                let age = vett_view::format_age(at, jiff::Timestamp::now());
                format!("Offline, as synced {age}")
            }
            None => "Offline".to_owned(),
        };
        c::alert(ui, c::Tone::Warning, &what);
        if let Some(e) = error {
            let why = RichText::new(e).size(12.0).color(theme::text3());
            ui.add(egui::Label::new(why).wrap());
        }
        ui.add_space(6.0);
        // The age goes on by itself.
        ui.ctx().request_repaint_after(Duration::from_secs(30));
    }

    /// The switcher between the pages of the tab.
    fn pages(&mut self, ui: &mut Ui) {
        let pages = self.frame.pages.clone();
        if pages.pages.is_empty() {
            return;
        }
        let items: Vec<_> = pages
            .pages
            .iter()
            .map(|(_, name)| (name.clone(), None, None))
            .collect();
        let going = self.going.as_ref();
        let on = going.and_then(|(to, _)| pages.pages.iter().position(|(id, _)| id == to));
        let id = egui::Id::unique(("phone-pages", &self.frame.slot));
        let on = Some(on.unwrap_or(pages.shown));
        let (picked, _) = c::segmented_scrolling(ui, id, &items, on);
        if let Some(i) = picked.filter(|i| *i != pages.shown)
            && let Some((page, _)) = pages.pages.get(i)
        {
            let now = ui.input(|i| i.time);
            self.turn(To::Page(page.clone()), i > pages.shown, now);
        }
    }

    // ---- the page ----

    fn body(&mut self, ui: &mut Ui, now: f64) {
        let size = ui.available_size().round();
        if size != self.body_size {
            self.body_size = size;
            let (width, height) = (size.x, size.y);
            self.send(Command::Resize { width, height });
        }
        let area = ui.max_rect();
        let (body, going) = (&self.frame.body, self.going.is_some());
        // What a swipe leaves shows until it is away.
        let away = !self.slide.view && self.slide.leaves.is_some();
        if *body == Body::Loading || (going && !away) {
            // A loaded page is there within a frame or two: no flash of a spinner.
            let since = *self.loading_since.get_or_insert(now);
            if now - since > SAY_LOADING_SECS {
                icons::spinner(ui.painter(), area.center(), 14.0, theme::text2(), now);
            }
            ui.ctx().request_repaint();
            return;
        }
        self.loading_since = None;
        self.drag(ui.ctx(), area, now);
        let slid = self.slide.by.round();
        let (page, view) = if self.slide.view {
            (0.0, slid)
        } else {
            (slid, 0.0)
        };
        let moved = area.translate(Vec2::new(page, self.pull.give.round()));
        let clip = ui
            .clip_rect()
            .intersect(area.expand2(Vec2::new(MARGIN, 10.0)));
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(moved).id_salt("page"));
        inside.set_clip_rect(clip);
        render::slide_views(ui.ctx(), view);
        self.page(&mut inside);
        self.views = render::take_views(ui.ctx());
        if let Some((To::View { index, .. }, ..)) = &self.slide.leaves
            && self.views.as_ref().is_some_and(|v| v.shown == *index)
        {
            self.slide.arrived(area.width());
            // It was drawn once where the old one went.
            ui.ctx().request_discard("the view swiped to is there");
        }
        if let Some((.., since)) = &self.slide.leaves
            && now - since > SAY_LOADING_SECS * 2.0
        {
            icons::spinner(ui.painter(), area.center(), 14.0, theme::text2(), now);
        }
        self.spinner(ui.ctx(), area, now);
    }

    fn page(&mut self, ui: &mut Ui) {
        match &self.frame.body {
            Body::Loading => {}
            Body::None => {
                ui.centered_and_justified(|ui| {
                    let text = "No package on the computer has a page for phones.";
                    ui.label(RichText::new(text).color(theme::text3()));
                });
            }
            Body::Error(e) => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(RichText::new(e).color(theme::red()));
                });
            }
            Body::Tree(tree) => {
                let mut out = Vec::new();
                let mut cx = Cx {
                    frame: &self.frame,
                    forms: &mut self.forms,
                    out: &mut out,
                    now: jiff::Timestamp::now(),
                };
                render::widget(ui, tree, &mut cx);
                for c in out {
                    self.send(c);
                }
            }
        }
    }

    /// Follows a finger on the page: it gives, a pull down refreshes, a swipe sideways goes to
    /// the page beside it.
    fn drag(&mut self, ctx: &egui::Context, area: egui::Rect, now: f64) {
        let covered = self.sheet.is_some() || ctx.memory(|m| m.top_modal_layer().is_some());
        let (pressed, held, at, dt) = ctx.input(|i| {
            let p = &i.pointer;
            let at = p.interact_pos();
            (p.primary_pressed(), p.primary_down(), at, i.stable_dt)
        });
        if !(held && self.pull.drag == Some(Drag::Sideways))
            && self.slide.step(area.width(), now, dt)
        {
            ctx.request_repaint();
        }
        let pull = &mut self.pull;
        if covered {
            pull.from = None;
        } else if pressed {
            pull.from = at.filter(|p| area.contains(*p));
            pull.drag = None;
        }
        if let (Some(from), Some(at), true) = (pull.from, at, held) {
            let moved = at - from;
            if pull.drag.is_none() && moved.length() > SLOP {
                let bar = self.views.as_ref().and_then(|v| v.bar);
                let sideways = moved.x.abs() > moved.y.abs();
                pull.drag = Some(if sideways && bar.is_some_and(|b| b.contains(from)) {
                    Drag::Inside
                } else if sideways {
                    Drag::Sideways
                } else if ctx.dragged_id().is_some() {
                    Drag::Inside
                } else {
                    Drag::Page
                });
            }
            match pull.drag {
                Some(Drag::Page) => pull.give = give(moved.y, area.height()),
                Some(Drag::Sideways) => {
                    // The list under it does not go along.
                    ctx.stop_dragging();
                    self.follow(from, moved.x, area.width());
                }
                Some(Drag::Inside) | None => {}
            }
            return;
        }
        let goal = if now < pull.refreshing_until {
            pull.gap
        } else {
            0.0
        };
        if (pull.give - goal).abs() > f32::EPSILON {
            pull.give = goal + (pull.give - goal) * (-dt.min(0.1) / SPRING).exp();
            if (pull.give - goal).abs() < 0.5 {
                pull.give = goal;
            }
            ctx.request_repaint();
        }
        let Some(from) = pull.from.take() else {
            return;
        };
        let drag = pull.drag.take();
        if drag == Some(Drag::Sideways) {
            let moved = at.map_or(0.0, |at| at.x - from.x);
            let to = self.beside(from, moved < 0.0);
            if let Some(to) = to.filter(|_| moved.abs() > SWIPE) {
                self.turn(to, moved < 0.0, now);
            }
        } else if drag.is_some() && self.pull.pulled.by > PULL && !self.frame.back {
            // A detail has no list to read again.
            self.pull.refreshing_until = now + REFRESHING_SECS;
            self.pull.gap = if drag == Some(Drag::Page) { PULL } else { 0.0 };
            self.send(Command::Button(serde_json::json!({ "refresh": true })));
        }
    }

    /// What a swipe from `from` goes to, `right` being what is right of the page. Under the
    /// titles of the views inside a page those come first, and after the last the page beside.
    fn beside(&self, from: egui::Pos2, right: bool) -> Option<To> {
        // A finger on a text being written is about the text.
        if self.typing {
            return None;
        }
        let next = |i: usize| if right { Some(i + 1) } else { i.checked_sub(1) };
        if let Some(v) = self.views.as_ref().filter(|v| from.y > v.top)
            && let Some(index) = next(v.shown).filter(|i| *i < v.count)
        {
            let state_key = v.state_key.clone();
            return Some(To::View { state_key, index });
        }
        let pages = &self.frame.pages;
        let (page, _) = next(pages.shown).and_then(|i| pages.pages.get(i))?;
        Some(To::Page(page.clone()))
    }

    /// The page goes along with a finger that moved `by` sideways; it only gives where there
    /// is nothing beside it.
    fn follow(&mut self, from: egui::Pos2, by: f32, width: f32) {
        let to = self.beside(from, by < 0.0);
        self.slide.leaves = None;
        self.slide.view = matches!(to, Some(To::View { .. }));
        self.slide.by = if to.is_some() {
            by
        } else {
            give(by, width) / 2.0
        };
    }

    /// Goes to `to`, which comes from the right or the left.
    fn turn(&mut self, to: To, right: bool, now: f64) {
        self.slide.view = matches!(to, To::View { .. });
        match &to {
            To::Page(page) => self.go(page, now),
            To::View { state_key, index } => self.send(Command::SelectPage {
                state_key: state_key.clone(),
                index: index + 1,
            }),
        }
        self.slide.leaves = Some((to, right, now));
    }

    /// The mark of a pull to refresh, in the gap it opens.
    fn spinner(&mut self, ctx: &egui::Context, area: egui::Rect, now: f64) {
        let inside = render::take_pulled(ctx);
        let pull = &mut self.pull;
        let refreshing = now < pull.refreshing_until;
        let pulled = if inside.by > pull.give {
            inside
        } else {
            let (by, top) = (pull.give.max(0.0), area.top());
            render::Pulled { by, top }
        };
        // Where it was pulled is where it refreshes.
        let top = if pulled.by > 0.0 {
            pulled.top
        } else {
            pull.pulled.top
        };
        pull.pulled = render::Pulled { by: pulled.by, top };
        let shown = if refreshing {
            1.0
        } else {
            (pulled.by / PULL).min(1.0)
        };
        if shown <= 0.2 || (self.frame.back && !refreshing) {
            return;
        }
        let least = if refreshing { 24.0 } else { 0.0 };
        let center = egui::pos2(area.center().x, top + (pulled.by / 2.0).max(least));
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("phone-pull"));
        let p = ctx.layer_painter(layer);
        p.circle_filled(center, 16.0 * shown, theme::bg3());
        // It turns once letting go refreshes.
        let time = if shown < 1.0 { 0.0 } else { now };
        let color = theme::text().gamma_multiply(shown);
        icons::spinner(&p, center, 8.0 * shown, color, time);
        ctx.request_repaint();
    }

    // ---- below the page ----

    /// How many rows are selected, and the way out of it.
    fn selection(&mut self, ui: &mut Ui) {
        let n = self.frame.table.selected.len();
        if n == 0 || self.frame.back {
            return;
        }
        egui::Panel::bottom("phone-selection")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg2())
                    .inner_margin(egui::Margin::symmetric(16, 2)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{n} selected")).color(theme::text()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(c::Button::ghost("Clear")).clicked() {
                            self.send(Command::ClearSelection);
                        }
                    });
                });
            });
    }

    /// The first tabs, and "More" for the rest.
    fn tabs(&mut self, ui: &mut Ui, now: f64) {
        let tabs = self.frame.tabs.clone();
        let shown = if tabs.len() > BAR {
            BAR - 1
        } else {
            tabs.len()
        };
        let places = shown + usize::from(tabs.len() > shown || self.who.is_some());
        let going = self.going.as_ref().map(|(to, _)| to);
        let slot = going
            .filter(|to| tabs.iter().any(|(id, _)| id == *to))
            .or(self.frame.slot.as_ref())
            .cloned();
        #[allow(clippy::cast_precision_loss, reason = "a few tabs")]
        let size = Vec2::new(ui.available_width() / places.max(1) as f32, 58.0);
        let mut tapped = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (id, name) in &tabs[..shown] {
                let on = slot.as_ref() == Some(id);
                if place(ui, size, Some(Icon::for_tab(&id.0)), name, on) {
                    tapped = Some(id.clone());
                }
            }
            if places > shown {
                let on = tabs[shown..]
                    .iter()
                    .any(|(id, _)| slot.as_ref() == Some(id));
                if place(ui, size, None, "More", on) {
                    self.sheet = Some(Sheet::More);
                }
            }
        });
        if let Some(id) = tapped {
            self.go(&id, now);
        }
    }

    // ---- over the page ----

    fn sheets(&mut self, ctx: &egui::Context, now: f64) {
        self.confirm(ctx);
        self.overlay(ctx);
        match self.sheet {
            Some(Sheet::More) => self.more(ctx, now),
            Some(Sheet::Diagnostics) => {
                let lines = &self.frame.diagnostics;
                let close = sheet(ctx, "phone-diagnostics", |ui| {
                    title(ui, "Diagnostics");
                    if lines.is_empty() {
                        ui.label(RichText::new("Packages loaded cleanly.").color(theme::text2()));
                    }
                    for l in lines {
                        let text = RichText::new(l).size(13.0).color(theme::text2());
                        ui.add(egui::Label::new(text).wrap());
                        ui.add_space(4.0);
                    }
                });
                if close {
                    self.sheet = None;
                }
            }
            Some(Sheet::Forget) => {
                let (mut yes, mut no) = (false, false);
                let close = sheet(ctx, "phone-forget", |ui| {
                    title(ui, "Forget this computer?");
                    let text = "The pairing and the kept pages go from this phone. To also \
                                remove it there, run `vett device revoke` on the computer.";
                    ui.label(RichText::new(text).color(theme::text2()));
                    ui.add_space(16.0);
                    yes = ui
                        .add(
                            c::Button::new("Forget")
                                .variant(c::Variant::Danger)
                                .full_width(),
                        )
                        .clicked();
                    ui.add_space(8.0);
                    no = ui.add(c::Button::new("Go back").full_width()).clicked();
                });
                if yes {
                    self.asks = Some(Asks::Forget);
                }
                if close || yes || no {
                    self.sheet = None;
                }
            }
            None => {}
        }
    }

    fn more(&mut self, ctx: &egui::Context, now: f64) {
        let tabs = &self.frame.tabs;
        let rest = if tabs.len() > BAR {
            &tabs[BAR - 1..]
        } else {
            &[]
        };
        let (mut to, mut next, mut asks) = (None, Some(Sheet::More), None);
        let close = sheet(ctx, "phone-more", |ui| {
            for (id, name) in rest {
                let on = self.frame.slot.as_ref() == Some(id);
                if row(ui, Some(Icon::for_tab(&id.0)), name, on) {
                    to = Some(id.clone());
                }
            }
            if !rest.is_empty() {
                ui.separator();
            }
            if let Some(who) = &self.who {
                let line = format!("{} · {}", who.endpoint.addr, who.may());
                ui.add_space(4.0);
                ui.label(RichText::new(line).size(13.0).color(theme::text3()));
                if row(ui, Some(Icon::Refresh), "Pair with another computer", false) {
                    asks = Some(Asks::Pair(None));
                }
                if row(ui, Some(Icon::Close), "Forget this computer", false) {
                    next = Some(Sheet::Forget);
                }
            }
            let n = self.frame.diagnostics.len();
            let label = if n == 0 {
                "Diagnostics".to_owned()
            } else {
                format!("Diagnostics ({n})")
            };
            if row(ui, Some(Icon::Bug), &label, false) {
                next = Some(Sheet::Diagnostics);
            }
        });
        self.sheet = next.filter(|_| !close && asks.is_none());
        self.asks = self.asks.take().or(asks);
        if let Some(id) = to {
            self.go(&id, now);
        }
    }

    fn confirm(&self, ctx: &egui::Context) {
        let Some(q) = &self.frame.confirm else {
            return;
        };
        let mut answer = None;
        let beside = sheet(ctx, "phone-confirm", |ui| {
            title(ui, &format!("{}?", q.label));
            ui.label(RichText::new(format!("on {}", q.page)).color(theme::text3()));
            ui.add_space(8.0);
            if q.effects.is_empty() {
                ui.label(RichText::new("No recorded effects.").color(theme::text2()));
            }
            for e in &q.effects {
                let e = RichText::new(format!("• {e}")).color(theme::text2());
                ui.add(egui::Label::new(e).wrap());
            }
            egui::CollapsingHeader::new("Preview").show(ui, |ui| {
                let text = RichText::new(&q.preview).monospace().size(12.0);
                ui.add(egui::Label::new(text).wrap());
            });
            ui.add_space(16.0);
            let yes = c::Button::primary(&q.label).icon(Icon::Check).full_width();
            if ui.add(yes).clicked() {
                answer = Some(true);
            }
            ui.add_space(8.0);
            if ui.add(c::Button::new("Go back").full_width()).clicked() {
                answer = Some(false);
            }
        });
        if let Some(yes) = answer.or(beside.then_some(false)) {
            self.send(Command::Confirm(yes));
        }
    }

    /// The projects to focus. The list of keys has nothing to say on a phone.
    fn overlay(&mut self, ctx: &egui::Context) {
        let Some(Overlay::Focus(dialog)) = &self.frame.overlay else {
            self.group_name = None;
            return;
        };
        let (name, mut out) = (&mut self.group_name, Vec::new());
        let close = sheet(ctx, "phone-focus", |ui| {
            title(ui, "Focus projects");
            // Its buttons do not fit beside each other on every phone.
            ui.spacing_mut().button_padding.x = 10.0;
            focus_dialog(ui, dialog, name, &mut out);
        });
        if close {
            out.push(Command::Back);
        }
        for c in out {
            self.send(c);
        }
    }

    fn toasts(&self, ctx: &egui::Context) {
        let lasts = Duration::from_secs(TOAST_SECS);
        let live: Vec<_> = self
            .frame
            .toasts
            .iter()
            .filter(|t| t.at.elapsed() < lasts)
            .rev()
            .take(3)
            .collect();
        let progress = self.frame.progress.as_ref();
        if live.is_empty() && progress.is_none() {
            return;
        }
        if !live.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        let width = ctx.content_rect().width() - 24.0;
        let above = if self.typing { -12.0 } else { -70.0 };
        egui::Area::new(egui::Id::unique("phone-toasts"))
            .anchor(Align2::CENTER_BOTTOM, [0.0, above])
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                let shell = egui::Frame::new()
                    .fill(theme::bg3())
                    .stroke(egui::Stroke::new(1.0, theme::line_hi()))
                    .corner_radius(12)
                    .inner_margin(egui::Margin::symmetric(14, 12));
                if let Some(text) = progress {
                    shell.show(ui, |ui| {
                        ui.set_width(width - 28.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(text).color(theme::text()));
                        });
                    });
                }
                for t in live.into_iter().rev() {
                    let color = match t.level {
                        Level::Info => theme::text(),
                        Level::Success => theme::green(),
                        Level::Error => theme::red(),
                    };
                    let shown = shell.show(ui, |ui| {
                        ui.set_width(width - 28.0);
                        ui.add(egui::Label::new(RichText::new(&t.text).color(color)).wrap());
                    });
                    if shown.response.interact(Sense::click()).clicked() {
                        self.send(Command::DismissToast(t.id));
                    }
                }
            });
    }
}

/// How far a page `height` high goes along with a finger that moved `by`: the further, the
/// less, as a scrolled list does at its end.
fn give(by: f32, height: f32) -> f32 {
    let past = (by.abs() - SLOP).max(0.0);
    let height = height.max(1.0);
    by.signum() * height * (1.0 - 1.0 / (past * 0.55 / height + 1.0))
}

/// An icon to tap in the title line.
fn icon_button(ui: &mut Ui, icon: Icon, on: bool) -> bool {
    let (at, resp) = ui.allocate_exact_size(Vec2::splat(TOUCH), Sense::click());
    let color = if on { theme::accent() } else { theme::text2() };
    if resp.is_pointer_button_down_on() {
        ui.painter().circle_filled(at.center(), 20.0, theme::bg3());
    }
    icons::paint(ui.painter(), at.shrink(14.0), icon, color);
    resp.clicked()
}

/// One place of the bar below; without an icon it has three dots.
fn place(ui: &mut Ui, size: Vec2, icon: Option<Icon>, name: &str, on: bool) -> bool {
    let (at, resp) = ui.allocate_exact_size(size, Sense::click());
    let color = if on { theme::accent() } else { theme::text3() };
    let p = ui.painter().with_clip_rect(at.shrink2(Vec2::new(2.0, 0.0)));
    if resp.is_pointer_button_down_on() {
        p.rect_filled(at.shrink(4.0), 12.0, theme::bg2());
    }
    let mark = egui::Rect::from_center_size(at.center() - Vec2::new(0.0, 9.0), Vec2::splat(20.0));
    match icon {
        Some(icon) => icons::paint(&p, mark, icon, color),
        None => {
            for x in [-7.0, 0.0, 7.0] {
                p.circle_filled(mark.center() + Vec2::new(x, 0.0), 2.0, color);
            }
        }
    }
    let text = p.layout_no_wrap(name.to_owned(), theme::ui_font(11.0), color);
    // A long name is cut at its end, not at both.
    let left = (at.center().x - text.size().x / 2.0).max(at.left() + 4.0);
    p.galley(egui::pos2(left, at.center().y + 8.0), text, color);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, PointerButton, Pos2, RawInput, Rect, Shape};
    use serde_json::json;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
    use vett_gui::scripted::session::Bridge;

    use super::*;

    const SCREEN: Vec2 = Vec2::new(360.0, 760.0);

    /// The chrome over a session the test plays.
    struct Hand {
        ctx: egui::Context,
        phone: Phone,
        commands: UnboundedReceiver<Command>,
        updates: std::sync::mpsc::Sender<ToUi>,
        time: f64,
        texts: Vec<(String, Rect)>,
    }

    fn walk(s: &Shape, out: &mut Vec<(String, Rect)>) {
        match s {
            Shape::Text(t) => out.push((t.galley.text().to_owned(), t.visual_bounding_rect())),
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }

    impl Hand {
        fn on(frame: Frame) -> Self {
            let ctx = egui::Context::default();
            crate::app::style(&ctx);
            let (commands, sent) = unbounded_channel();
            let (updates, received) = std::sync::mpsc::channel();
            let bridge = Bridge {
                commands,
                updates: received,
            };
            let mut hand = Self {
                ctx,
                phone: Phone::new(Link::of(bridge), None, None),
                commands: sent,
                updates,
                time: 0.0,
                texts: Vec::new(),
            };
            hand.show(frame);
            hand.sent();
            hand
        }

        fn show(&mut self, frame: Frame) {
            self.updates.send(ToUi::Frame(Box::new(frame))).unwrap();
            // A panel or a sheet has its size after the first.
            for _ in 0..3 {
                self.draw(Vec::new());
            }
        }

        fn draw(&mut self, events: Vec<Event>) -> Option<Asks> {
            self.time += 0.02;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
                time: Some(self.time),
                events,
                ..RawInput::default()
            };
            let mut asks = None;
            let phone = &mut self.phone;
            let mut out = self.ctx.run_ui(input, |ui| asks = phone.show(ui));
            out.textures_delta.clear();
            self.texts.clear();
            for c in &out.shapes {
                walk(&c.shape, &mut self.texts);
            }
            asks
        }

        fn at(&self, text: &str) -> Pos2 {
            let found = self.texts.iter().rev().find(|(t, _)| t == text);
            let (_, at) = found.unwrap_or_else(|| panic!("no `{text}`: {:?}", self.texts));
            at.center()
        }

        fn has(&self, text: &str) -> bool {
            self.texts.iter().any(|(t, _)| t.contains(text))
        }

        fn button(at: Pos2, pressed: bool) -> Vec<Event> {
            let button = Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            vec![Event::PointerMoved(at), button]
        }

        fn tap_at(&mut self, at: Pos2) {
            self.draw(Self::button(at, true));
            self.draw(Self::button(at, false));
            for _ in 0..3 {
                self.draw(Vec::new());
            }
        }

        fn tap(&mut self, text: &str) -> Vec<Command> {
            self.tap_at(self.at(text));
            self.sent()
        }

        fn sent(&mut self) -> Vec<Command> {
            std::iter::from_fn(|| self.commands.try_recv().ok())
                .filter(|c| !matches!(c, Command::Resize { .. }))
                .collect()
        }
    }

    fn frame(tabs: &[&str]) -> Frame {
        let id = |t: &&str| (TabId::from(*t), t.to_uppercase());
        let tabs: Vec<_> = tabs.iter().map(id).collect();
        let first = tabs.first().map(|(id, _)| id.clone());
        let line = json!({ "type": "text", "text": "the page" });
        Frame {
            status: Status::Connected,
            tabs,
            active: first.clone(),
            slot: first,
            body: Body::Tree(serde_json::from_value(line).unwrap()),
            touch: true,
            ..Frame::default()
        }
    }

    #[test]
    fn the_first_tabs_are_in_the_bar_and_the_rest_under_more() {
        let mut h = Hand::on(frame(&["a", "b", "c", "d", "e"]));
        assert!(h.has("E") && !h.has("More"), "five fit: {:?}", h.texts);

        let mut h2 = Hand::on(frame(&["a", "b", "c", "d", "e", "f"]));
        assert!(!h2.has("E") && !h2.has("F"));
        assert_eq!(h2.tap("More"), []);
        assert!(h2.has("E") && h2.has("F") && h2.has("Diagnostics"));
        assert_eq!(h2.tap("F"), [Command::SelectTab("f".into())]);
        assert!(!h2.has("Diagnostics"), "the sheet is gone");
        assert_eq!(h.tap("B"), [Command::SelectTab("b".into())]);
    }

    #[test]
    fn back_closes_what_is_open_then_returns_to_the_tab_before() {
        let mut h = Hand::on(frame(&["a", "b", "c", "d", "e", "f"]));
        let b = Frame {
            active: Some("b".into()),
            slot: Some("b".into()),
            ..frame(&["a", "b", "c", "d", "e", "f"])
        };
        h.show(Frame {
            back: true,
            ..b.clone()
        });
        h.tap("More");
        assert!(h.phone.back(), "the sheet");
        assert_eq!(h.sent(), []);
        assert!(h.phone.back(), "what the page has open");
        assert_eq!(h.sent(), [Command::Back]);
        h.show(b);
        assert!(h.phone.back());
        assert_eq!(h.sent(), [Command::SelectTab("a".into())]);
        h.show(frame(&["a", "b", "c", "d", "e", "f"]));
        assert!(
            !h.phone.back(),
            "nothing left: the app goes to the background"
        );
    }

    #[test]
    fn selected_rows_are_counted_and_cleared() {
        let mut f = frame(&["a"]);
        assert!(!Hand::on(f.clone()).has("selected"));
        f.table.selected = vec!["x".into(), "y".into()].into_iter().collect();
        let mut h = Hand::on(f);
        assert!(h.has("2 selected"));
        assert_eq!(h.tap("Clear"), [Command::ClearSelection]);
    }

    #[test]
    fn pulling_the_page_down_refreshes_it() {
        let mut h = Hand::on(frame(&["a"]));
        let top = Pos2::new(180.0, 200.0);
        h.draw(Hand::button(top, true));
        for y in [220.0, 260.0, 320.0] {
            h.draw(vec![Event::PointerMoved(Pos2::new(182.0, y))]);
        }
        let gave = h.phone.pull.give;
        assert!(gave > PULL && gave < 120.0, "{gave}");
        assert_eq!(h.sent(), [], "not before it is let go");
        h.draw(Hand::button(Pos2::new(182.0, 320.0), false));
        assert_eq!(h.sent(), [Command::Button(json!({ "refresh": true }))]);

        // It stays below the mark that turns meanwhile, and goes back after.
        let mut later = |frames: usize| {
            for _ in 0..frames {
                h.draw(Vec::new());
            }
            h.phone.pull.give
        };
        assert!((later(50) - PULL).abs() < f32::EPSILON);
        assert!(later(100).abs() < f32::EPSILON);

        // A short one, or one sideways, does nothing.
        for to in [Pos2::new(180.0, 240.0), Pos2::new(20.0, 300.0)] {
            h.draw(Hand::button(top, true));
            h.draw(vec![Event::PointerMoved(to)]);
            h.draw(Hand::button(to, false));
            assert_eq!(h.sent(), []);
        }
    }

    #[test]
    fn a_page_goes_back_to_its_place() {
        let mut h = Hand::on(frame(&["a"]));
        for to in [300.0, 100.0] {
            h.draw(Hand::button(Pos2::new(180.0, 200.0), true));
            h.draw(vec![Event::PointerMoved(Pos2::new(180.0, to))]);
            assert!(h.phone.pull.give * (to - 200.0) > 0.0);
            h.draw(Hand::button(Pos2::new(180.0, to), false));
            for _ in 0..60 {
                h.draw(Vec::new());
            }
            assert!(h.phone.pull.give.abs() < f32::EPSILON);
        }
    }

    #[test]
    fn a_swipe_sideways_goes_to_the_page_beside_it() {
        let mut f = frame(&["a"]);
        f.pages.pages = ["a", "b"].map(|p| (p.into(), p.to_uppercase())).to_vec();
        let mut h = Hand::on(f);
        let mut swipe = |from: f32, to: f32| {
            h.draw(Hand::button(Pos2::new(from, 300.0), true));
            h.draw(vec![Event::PointerMoved(Pos2::new(to, 310.0))]);
            h.draw(Hand::button(Pos2::new(to, 310.0), false));
            h.sent()
        };
        assert_eq!(swipe(100.0, 250.0), [], "nothing is before the first");
        assert_eq!(swipe(200.0, 160.0), [], "too short");
        assert_eq!(swipe(250.0, 100.0), [Command::SelectTab("b".into())]);
        // It goes away to the left, and what comes, comes from the right.
        h.draw(Vec::new());
        assert!(h.phone.slide.by < 0.0);
        let mut f = h.phone.frame.clone();
        f.active = Some("b".into());
        h.updates.send(ToUi::Frame(Box::new(f))).unwrap();
        h.draw(Vec::new());
        assert!(h.phone.slide.by > 0.0);
        for _ in 0..60 {
            h.draw(Vec::new());
        }
        assert!(h.phone.slide.by.abs() < f32::EPSILON);
    }

    #[test]
    fn a_swipe_goes_through_the_views_of_a_detail_and_then_to_the_next_page() {
        let mut f = frame(&["a"]);
        f.back = true;
        f.pages.pages = ["a", "b"].map(|p| (p.into(), p.to_uppercase())).to_vec();
        let tree = |shown: usize| {
            let page = |t: &str| json!({ "title": t, "child": { "type": "text", "text": t } });
            let tabs = json!({ "type": "tabs", "pages": [page("Overview"), page("Checks")],
                "selected": shown, "select": { "state_key": "page" } });
            // In a pane as high as the rest of the page, as in every package.
            let page = json!({ "type": "col", "children": [tabs], "sizes": [{ "fill": 1 }] });
            Body::Tree(serde_json::from_value(page).unwrap())
        };
        f.body = tree(1);
        let mut h = Hand::on(f.clone());
        let swipe = |h: &mut Hand, y: f32| {
            h.draw(Hand::button(Pos2::new(300.0, y), true));
            h.draw(vec![Event::PointerMoved(Pos2::new(100.0, y))]);
            h.draw(Hand::button(Pos2::new(100.0, y), false));
            h.sent()
        };
        let second = Command::SelectPage {
            state_key: "page".into(),
            index: 2,
        };
        assert_eq!(swipe(&mut h, 400.0), [second]);
        assert!(h.phone.slide.view);
        f.body = tree(2);
        h.show(f);
        assert!(h.phone.slide.leaves.is_none(), "it is there");
        assert_eq!(swipe(&mut h, 400.0), [Command::SelectTab("b".into())]);
    }

    #[test]
    fn a_question_is_answered_with_buttons_a_finger_hits() {
        let mut f = frame(&["a"]);
        f.confirm = Some(vett_gui::scripted::shell::Confirmation {
            tab: "a".into(),
            action: "merge".into(),
            label: "Merge".into(),
            page: "Pull requests".into(),
            effects: vec!["merges #12".into()],
            preview: "gh pr merge 12".into(),
            token: None,
            form: None,
            launch: None,
        });
        let mut h = Hand::on(f);
        assert!(h.has("Merge?") && h.has("merges #12"));
        let apart = h.at("Go back").y - h.at("Merge").y;
        assert!(apart >= 44.0, "{apart}");
        assert_eq!(h.tap("Merge"), [Command::Confirm(true)]);
        assert_eq!(h.tap("Go back"), [Command::Confirm(false)]);
    }

    #[test]
    fn a_page_change_waits_for_the_page_and_then_shows_it() {
        let mut h = Hand::on(frame(&["a", "b"]));
        h.tap("B");
        assert!(!h.has("the page"), "the old page under the new title");
        h.show(Frame {
            active: Some("b".into()),
            slot: Some("b".into()),
            ..frame(&["a", "b"])
        });
        assert!(h.has("the page"));
    }

    #[test]
    fn a_long_error_leaves_room_for_the_page_and_says_what_shows() {
        let mut f = frame(&["a"]);
        f.status = Status::Connecting {
            attempt: 3,
            error: Some("no route to host ".repeat(4)),
        };
        let h = Hand::on(f);
        assert!(h.has("Offline") && h.has("the page"));
    }
}
