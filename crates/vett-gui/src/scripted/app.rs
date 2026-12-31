//! The window: a vertical tab rail, query field, project focus, toasts, the confirmation dialog, the
//! diagnostics panel and the active tab's view.

use std::time::Duration;

use eframe::egui::{self, RichText, Ui};

use vett_protocol::TabId;
use vett_view::Pages;

use super::focus::focus_dialog;
use super::keys;
use super::render::{self, Cx, FormBuffers};
use super::session::{Bridge, ToUi};
use super::shell::{Body, Command, Frame, Level, Overlay, Status, UiEffect};
use crate::components as c;
use crate::icons::{self, Icon};
use crate::terminal::{Dock, Note};
use crate::theme;
use crate::workflows::{self, Workflows};

const TOAST_SECS: u64 = 6;
/// Where a toast's text wraps, in points.
const TOAST_WIDTH: f32 = 340.0;

pub struct ScriptedApp {
    bridge: Bridge,
    frame: Frame,
    query: String,
    focus_query: bool,
    forms: FormBuffers,
    show_diagnostics: bool,
    /// The rail shows icons only.
    nav_collapsed: bool,
    /// The view area last reported.
    body_size: egui::Vec2,
    /// The page clicked, until the session shows it.
    going: Option<Going>,
    /// The name being typed in the focus dialog.
    group_name: Option<String>,
    terminal: Dock,
    workflows: Workflows,
}

struct Going {
    to: TabId,
    /// When it was clicked, in the window's time; set by the first frame after it.
    since: Option<f64>,
    /// The session's last frame, which is of another page.
    before: Frame,
}

/// A page there sooner than this shows without a word about loading.
const SAY_LOADING_SECS: f64 = 0.1;
/// A click the session did not follow (the page is gone) is forgotten after this.
const GIVE_UP_SECS: f64 = 3.0;

const NAV_WIDE: f32 = 208.0;
const NAV_NARROW: f32 = 60.0;
/// The room of the rows below the tabs.
const NAV_FOOTER: f32 = 160.0;
const NAV_ROW: f32 = 38.0;

/// Ease out (cubic): fast start, soft landing.
fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

impl ScriptedApp {
    pub fn new(bridge: Bridge) -> Self {
        ScriptedApp {
            bridge,
            frame: Frame::default(),
            query: String::new(),
            focus_query: false,
            forms: FormBuffers::default(),
            show_diagnostics: false,
            nav_collapsed: false,
            body_size: egui::Vec2::ZERO,
            going: None,
            group_name: None,
            terminal: Dock::default(),
            workflows: Workflows::default(),
        }
    }

    fn send(&self, c: Command) {
        let _ = self.bridge.commands.send(c);
    }

    /// Goes to a page that was clicked. It is highlighted from this frame on: neither the
    /// session's answer nor the page's first drawing, which takes longest, is waited for.
    fn go(&mut self, to: &TabId) {
        self.workflows.leave();
        self.send(Command::SelectTab(to.clone()));
        if self.frame.active.as_ref() == Some(to) {
            return;
        }
        let before = self.going.take().map(|g| g.before);
        self.going = Some(Going {
            to: to.clone(),
            since: None,
            before: before.unwrap_or_else(|| self.frame.clone()),
        });
        self.show_going();
    }

    /// Shows the page being gone to in place of the one the session sent.
    fn show_going(&mut self) {
        let Some(to) = self.going.as_ref().map(|g| g.to.clone()) else {
            return;
        };
        let f = &mut self.frame;
        if let Some(i) = f.pages.pages.iter().position(|(id, _)| *id == to) {
            f.pages.shown = i;
        } else {
            f.slot = Some(to.clone());
            f.pages = Pages::default();
        }
        f.active = Some(to);
        f.body = Body::Loading;
    }

    /// Forgets a click that is answered, or that never will be.
    fn arrive(&mut self, now: f64) {
        let Some(g) = &mut self.going else { return };
        let since = *g.since.get_or_insert(now);
        if now - since > GIVE_UP_SECS
            && let Some(g) = self.going.take()
        {
            self.frame = g.before;
        }
    }

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(u) = self.bridge.updates.try_recv() {
            match u {
                ToUi::Frame(f) => {
                    let switched = f.active != self.frame.active;
                    if switched && self.going.is_none() && self.frame.active.is_some() {
                        // Something else opened a page, to be seen.
                        self.workflows.leave();
                    }
                    let query_changed = f.query != self.frame.query || switched;
                    self.frame = *f;
                    if let Some(g) = &mut self.going {
                        if self.frame.active.as_ref() == Some(&g.to) {
                            self.going = None;
                        } else {
                            g.before = self.frame.clone();
                            self.show_going();
                        }
                    }
                    if query_changed {
                        self.query.clone_from(&self.frame.query);
                    }
                    self.forms.sync(&self.frame);
                }
                ToUi::Terminal(e) => self.terminal.open(ctx, e),
                ToUi::Effect(UiEffect::Copy(t)) => ctx.copy_text(t),
                ToUi::Effect(UiEffect::OpenUrl(u)) => {
                    if vett_launch::apps::browser_argv(None, &u)
                        .ok()
                        .and_then(|argv| spawn(argv.as_slice()))
                        .is_none()
                    {
                        ctx.open_url(egui::OpenUrl::new_tab(u));
                    }
                }
                ToUi::Effect(UiEffect::FocusQuery) => self.focus_query = true,
                ToUi::Effect(UiEffect::ToggleDiagnostics) => {
                    self.show_diagnostics = !self.show_diagnostics;
                }
                ToUi::Effect(UiEffect::Quit) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ToUi::Effect(UiEffect::Theme(t)) => theme::configure(ctx, &t),
            }
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        if self.terminal.asks() || self.workflows.asks() {
            return;
        }
        self.terminal.keys(ctx);
        // The page is out of sight: its shortcuts would change what nobody sees.
        if self.workflows.is_open() && self.frame.confirm.is_none() && self.frame.overlay.is_none()
        {
            return;
        }
        let typing = ctx.memory(|m| m.focused().is_some());
        if typing {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for k in keys::keys(&events) {
            self.send(Command::Key(k));
        }
    }

    /// The tab rail: icon and title per tab, a selection pill that slides between rows, hover
    /// highlights that fade, and a collapse toggle (the width animates).
    #[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
    fn nav(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let tabs = self.frame.tabs.clone();
        let wide = 1.0
            - ctx.animate_bool_with_time_and_easing(
                egui::Id::unique("nav-collapse"),
                self.nav_collapsed,
                0.2,
                ease_out,
            );
        ui.add_space(14.0);
        // Brand.
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            let (r, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 8.0, theme::accent());
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                "v",
                egui::FontId::new(17.0, theme::bold()),
                theme::bg0(),
            );
            if wide > 0.4 {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("vett")
                        .font(egui::FontId::new(18.0, theme::bold()))
                        .color(theme::text().gamma_multiply(wide)),
                );
            }
        });
        ui.add_space(18.0);
        let width = ui.available_width() - 16.0;
        let mut to = None;
        // What does not fit above the footer scrolls.
        egui::ScrollArea::vertical()
            .id_salt("nav-tabs")
            .max_height((ui.available_height() - NAV_FOOTER).max(NAV_ROW))
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                let top = ui.cursor().top();
                let left = ui.max_rect().left() + 8.0;
                let active = tabs
                    .iter()
                    .position(|(id, _)| self.frame.slot.as_ref() == Some(id))
                    .filter(|_| !self.workflows.is_open());
                // The pill: its y glides to the active row.
                if let Some(i) = active {
                    let y = ctx.animate_value_with_time(
                        egui::Id::unique("nav-pill"),
                        i as f32 * (NAV_ROW + 4.0),
                        c::GLIDE_SECS,
                    );
                    let pill = egui::Rect::from_min_size(
                        egui::pos2(left, top + y),
                        egui::vec2(width, NAV_ROW),
                    );
                    ui.painter().rect_filled(pill, 10.0, theme::bg3());
                }
                for (i, (id, title)) in tabs.iter().enumerate() {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(left, top + i as f32 * (NAV_ROW + 4.0)),
                        egui::vec2(width, NAV_ROW),
                    );
                    let resp = ui
                        .interact(rect, egui::Id::unique(("nav", &id.0)), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let resp = if wide < 0.5 {
                        resp.on_hover_text(title)
                    } else {
                        resp
                    };
                    let on = active == Some(i);
                    let hover = ctx.animate_bool_with_time(resp.id, resp.hovered() && !on, 0.12);
                    if hover > 0.0 {
                        ui.painter()
                            .rect_filled(rect, 10.0, theme::bg2().gamma_multiply(hover));
                    }
                    let color = if on {
                        theme::text()
                    } else {
                        c::mix(theme::text3(), theme::text2(), hover)
                    };
                    let icon_x =
                        rect.left() + 13.0 + (1.0 - wide) * ((width - 18.0) / 2.0 - 13.0 + 2.0);
                    let icon = egui::Rect::from_center_size(
                        egui::pos2(icon_x + 9.0, rect.center().y),
                        egui::vec2(18.0, 18.0),
                    );
                    icons::paint(ui.painter(), icon, Icon::for_tab(&id.0), color);
                    if wide > 0.05 {
                        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                        painter.text(
                            egui::pos2(icon.right() + 12.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            title,
                            theme::ui_font(14.0),
                            color.gamma_multiply(wide),
                        );
                    }
                    if resp.clicked() {
                        to = Some(id.clone());
                    }
                }
                ui.allocate_space(egui::vec2(width, tabs.len() as f32 * (NAV_ROW + 4.0)));
            });
        if let Some(id) = to {
            self.go(&id);
        }
        // Footer: diagnostics and collapse.
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(12.0);
            let n = self.frame.diagnostics.len();
            let rows = [
                (
                    if self.nav_collapsed {
                        Icon::Expand
                    } else {
                        Icon::Collapse
                    },
                    if self.nav_collapsed {
                        "Expand"
                    } else {
                        "Collapse"
                    }
                    .to_owned(),
                    false,
                    0,
                ),
                (
                    Icon::Bug,
                    "Diagnostics".to_owned(),
                    self.show_diagnostics,
                    1,
                ),
                (
                    Icon::Terminal,
                    "Terminal".to_owned(),
                    self.terminal.is_open(),
                    2,
                ),
                (
                    Icon::Workflow,
                    "Workflows".to_owned(),
                    self.workflows.is_open(),
                    3,
                ),
            ];
            for (icon, label, on, which) in rows {
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 34.0),
                    egui::Sense::click(),
                );
                let rect = rect.shrink2(egui::vec2(8.0, 0.0));
                let hover = ctx.animate_bool_with_time(resp.id, resp.hovered(), 0.12);
                let fill = if on {
                    theme::bg3()
                } else {
                    theme::bg2().gamma_multiply(hover)
                };
                ui.painter().rect_filled(rect, 9.0, fill);
                let color = c::mix(
                    theme::text3(),
                    theme::text(),
                    hover.max(f32::from(u8::from(on))),
                );
                let icon_x =
                    rect.left() + 13.0 + (1.0 - wide) * ((width - 18.0) / 2.0 - 13.0 + 2.0);
                let ir = egui::Rect::from_center_size(
                    egui::pos2(icon_x + 8.0, rect.center().y),
                    egui::vec2(16.0, 16.0),
                );
                icons::paint(ui.painter(), ir, icon, color);
                if (which == 1 && n > 0)
                    || (which == 2 && self.terminal.calls())
                    || (which == 3 && self.workflows.calls())
                {
                    let c = ir.right_top() + egui::vec2(1.0, 1.0);
                    ui.painter().circle_filled(c, 4.0, theme::yellow());
                }
                if wide > 0.05 {
                    let t = if which == 1 && n > 0 {
                        format!("{label} ({n})")
                    } else {
                        label
                    };
                    ui.painter().with_clip_rect(rect).text(
                        egui::pos2(ir.right() + 12.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        t,
                        theme::ui_font(13.0),
                        color.gamma_multiply(wide),
                    );
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() {
                    match which {
                        0 => self.nav_collapsed = !self.nav_collapsed,
                        1 => self.show_diagnostics = !self.show_diagnostics,
                        3 => self.workflows.show_or_hide(),
                        _ => self.terminal.show_or_hide(&ctx),
                    }
                }
                ui.add_space(2.0);
            }
        });
    }

    /// The header: search field, project focus and the connection state.
    fn header(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        if self.workflows.is_open() {
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                workflows::header(ui, self.workflows.working());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.status(ui);
                    self.standing(ui);
                });
            });
            ui.add_space(12.0);
            return;
        }
        let title = self
            .frame
            .tabs
            .iter()
            .find(|(id, _)| self.frame.slot.as_ref() == Some(id))
            .map(|(id, t)| (Icon::for_tab(&id.0), t.clone()));
        ui.horizontal(|ui| {
            ui.set_min_height(32.0);
            if let Some((icon, t)) = &title {
                let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                icons::paint(ui.painter(), r, *icon, theme::text2());
                ui.add_space(4.0);
                ui.label(
                    RichText::new(t)
                        .font(egui::FontId::new(19.0, theme::bold()))
                        .color(theme::text()),
                );
                ui.add_space(16.0);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.status(ui);
                self.standing(ui);
                ui.add_space(4.0);
                let keys = ui.add(c::IconButton::new(Icon::Keyboard, "Keys"));
                egui::Popup::menu(&keys)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| render::key_list(ui, &self.frame));
                ui.add_space(4.0);
                self.focus_picker(ui);
                ui.add_space(8.0);
                ui.scope(|ui| {
                    ui.set_max_width(420.0_f32.min(ui.available_width()));
                    self.query_bar(ui);
                });
            });
        });
        let mut out = Vec::new();
        render::page_switcher(ui, &self.frame, &mut out);
        render::added_actions(ui, &self.frame, &mut out);
        for c in out {
            match c {
                Command::SelectTab(id) => self.go(&id),
                c => self.send(c),
            }
        }
        for p in &self.frame.problems {
            ui.add_space(6.0);
            c::alert(ui, c::Tone::Warning, p);
        }
        ui.add_space(12.0);
    }

    /// A pill: a dot (it pulses while connecting) and the state.
    fn status(&self, ui: &mut Ui) {
        let (color, text, pulse) = match &self.frame.status {
            Status::Connected => (theme::green(), "Connected".to_owned(), false),
            Status::Connecting { attempt, error } => (
                theme::yellow(),
                match error {
                    Some(_) => format!("Reconnecting ({attempt})"),
                    None => "Connecting".into(),
                },
                true,
            ),
        };
        let galley = ui
            .painter()
            .layout_no_wrap(text, theme::ui_font(12.5), theme::text2());
        let size = egui::vec2(galley.size().x + 34.0, 30.0);
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
        if let Status::Connecting { error: Some(e), .. } = &self.frame.status {
            resp.on_hover_text(e);
        }
        ui.painter().rect_filled(rect, 15.0, theme::bg2());
        let c = egui::pos2(rect.left() + 15.0, rect.center().y);
        if pulse {
            let t = ui.input(|i| i.time);
            #[allow(clippy::cast_possible_truncation, reason = "a phase in 0..1")]
            let phase = (t * 1.4).fract() as f32;
            ui.painter().circle_filled(
                c,
                4.0 + phase * 6.0,
                color.gamma_multiply(0.45 * (1.0 - phase)),
            );
            ui.ctx().request_repaint();
        }
        ui.painter().circle_filled(c, 4.0, color);
        ui.painter().galley(
            egui::pos2(rect.left() + 26.0, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::text2(),
        );
    }

    /// Beside the connection: a newer vett or a pending restart, and that the machine is kept
    /// awake. Pointing at one says more.
    fn standing(&self, ui: &mut Ui) {
        let s = &self.frame.standing;
        if self.frame.status != Status::Connected {
            return;
        }
        let awake = s.awake.as_ref().map(|why| {
            let more = format!("The machine is kept awake: {why}. `power.keep_awake` sets when.");
            ("Awake".to_owned(), more, c::Tone::Neutral)
        });
        let version = s.version().map(|(label, how)| (label, how, c::Tone::Info));
        for (label, more, tone) in awake.into_iter().chain(version) {
            ui.add(c::Badge::new(&label, tone)).on_hover_text(more);
        }
    }

    fn focus_picker(&self, ui: &mut Ui) {
        let focus = self.frame.focus.clone();
        let text = match &self.frame.focus_group {
            Some(name) => name.clone(),
            None if focus.is_empty() => "all projects".to_owned(),
            None => focus.join(", "),
        };
        c::select("scripted-focus", &text, 120.0).show_ui(ui, |ui| {
            if ui
                .selectable_label(focus.is_empty(), "all projects")
                .clicked()
            {
                self.send(Command::SetFocus(Vec::new()));
            }
            for g in &self.frame.groups {
                let on = self.frame.focus_group.as_ref() == Some(&g.name);
                let item = egui::Button::selectable(on, RichText::new(&g.name).strong());
                let item = ui.add_enabled(!g.projects.is_empty(), item);
                if item.on_hover_text(g.projects.join(", ")).clicked() {
                    self.send(Command::FocusGroup(g.id.clone()));
                }
            }
            if ui.selectable_label(false, "Groups…").clicked() {
                self.send(Command::OpenFocus);
            }
            for p in &self.frame.projects {
                let on = focus.contains(p);
                if ui.selectable_label(on, p).clicked() {
                    let mut next: Vec<String> = focus.iter().filter(|f| *f != p).cloned().collect();
                    if !on {
                        next.push(p.clone());
                    }
                    self.send(Command::SetFocus(next));
                }
            }
        });
    }

    /// The filter field, with a search icon; `/` focuses it.
    fn query_bar(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 32.0), egui::Sense::hover());
        let focused =
            ui.ctx().memory(egui::Memory::focused) == Some(egui::Id::unique("scripted-query"));
        let glow = ui
            .ctx()
            .animate_bool_with_time(egui::Id::unique("query-glow"), focused, 0.15);
        ui.painter().rect_filled(rect, 10.0, theme::bg2());
        ui.painter().rect_stroke(
            rect,
            10.0,
            egui::Stroke::new(1.0, c::mix(theme::line(), theme::text3(), glow)),
            egui::StrokeKind::Inside,
        );
        let icon = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 18.0, rect.center().y),
            egui::vec2(15.0, 15.0),
        );
        icons::paint(
            ui.painter(),
            icon,
            Icon::Search,
            c::mix(theme::text3(), theme::text(), glow),
        );
        let inner = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 34.0, rect.top()),
            egui::pos2(rect.right() - 36.0, rect.bottom()),
        );
        let inner = c::text_line(ui, inner);
        let r = ui.put(
            inner,
            egui::TextEdit::singleline(&mut self.query)
                .id(egui::Id::unique("scripted-query"))
                .frame(egui::Frame::NONE)
                .hint_text("Filter…  state:open sort:updated-desc")
                .desired_width(f32::INFINITY),
        );
        if !focused && self.query.is_empty() {
            let k = egui::Rect::from_center_size(
                egui::pos2(rect.right() - 18.0, rect.center().y),
                egui::vec2(20.0, 20.0),
            );
            ui.painter().rect_stroke(
                k,
                5.0,
                egui::Stroke::new(1.0, theme::line_hi()),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                k.center(),
                egui::Align2::CENTER_CENTER,
                "/",
                theme::ui_font(12.0),
                theme::text3(),
            );
        }
        if self.focus_query {
            r.request_focus();
            self.focus_query = false;
        }
        if r.changed() {
            self.send(Command::SetQuery(self.query.clone()));
        }
        if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            r.surrender_focus();
        }
    }

    /// Toasts slide in from the right and fade out; a coloured icon gives the level.
    fn toasts(&self, ctx: &egui::Context) {
        let live: Vec<_> = self
            .frame
            .toasts
            .iter()
            .filter(|t| t.at.elapsed() < Duration::from_secs(TOAST_SECS))
            .collect();
        let progress = self.frame.progress.as_ref();
        if live.is_empty() && progress.is_none() {
            return;
        }
        if !live.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        egui::Area::new(egui::Id::unique("scripted-toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    if let Some(text) = progress {
                        progress_pill(ui, text);
                    }
                    for t in live {
                        let age = t.at.elapsed().as_secs_f32();
                        let enter = ease_out(age / 0.25);
                        let leave = ((Duration::from_secs(TOAST_SECS).as_secs_f32() - age) / 0.4)
                            .clamp(0.0, 1.0);
                        let alpha = enter.min(leave);
                        let (c, mark) = match t.level {
                            Level::Info => (theme::blue(), "i"),
                            Level::Success => (theme::green(), "✓"),
                            Level::Error => (theme::red(), "!"),
                        };
                        ui.scope(|ui| {
                            ui.set_opacity(alpha);
                            let r = egui::Frame::new()
                                .fill(theme::bg3())
                                .stroke(egui::Stroke::new(1.0, theme::line_hi()))
                                .corner_radius(12)
                                .shadow(egui::Shadow {
                                    offset: [0, 6],
                                    blur: 20,
                                    spread: 0,
                                    color: egui::Color32::from_black_alpha(120),
                                })
                                .inner_margin(egui::Margin {
                                    left: 14,
                                    right: 14,
                                    top: 10,
                                    bottom: 10,
                                })
                                .outer_margin(egui::Margin {
                                    left: 0,
                                    #[allow(clippy::cast_possible_truncation, reason = "-60..=0")]
                                    right: ((enter - 1.0) * 60.0) as i8,
                                    top: 0,
                                    bottom: 6,
                                })
                                .show(ui, |ui| {
                                    let g = ui.painter().layout(
                                        t.text.clone(),
                                        theme::ui_font(13.5),
                                        theme::text(),
                                        TOAST_WIDTH,
                                    );
                                    let size = egui::vec2(30.0 + g.size().x, g.size().y.max(20.0));
                                    let (rect, _) =
                                        ui.allocate_exact_size(size, egui::Sense::hover());
                                    let b = egui::pos2(rect.left() + 10.0, rect.top() + 10.0);
                                    ui.painter().circle_filled(b, 10.0, c.gamma_multiply(0.22));
                                    ui.painter().text(
                                        b,
                                        egui::Align2::CENTER_CENTER,
                                        mark,
                                        egui::FontId::new(12.0, theme::bold()),
                                        c,
                                    );
                                    let y = if g.rows.len() > 1 {
                                        rect.top()
                                    } else {
                                        rect.center().y - g.size().y / 2.0
                                    };
                                    ui.painter().galley(
                                        egui::pos2(rect.left() + 30.0, y),
                                        g,
                                        theme::text(),
                                    );
                                });
                            if r.response.interact(egui::Sense::click()).clicked() {
                                self.send(Command::DismissToast(t.id));
                            }
                        });
                    }
                });
            });
    }

    /// The diagnostics drawer at the bottom.
    fn diagnostics(&mut self, ui: &mut Ui) {
        if !self.show_diagnostics {
            return;
        }
        egui::Panel::bottom("scripted-diagnostics")
            .resizable(true)
            .default_size(180.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg0())
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    c::section_title(ui, "Diagnostics", None);
                    ui.add(c::Badge::new(
                        &self.frame.diagnostics.len().to_string(),
                        c::Tone::Neutral,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(c::IconButton::new(Icon::Close, "Close")).clicked() {
                            self.show_diagnostics = false;
                        }
                    });
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.frame.diagnostics.is_empty() {
                            c::empty_state(
                                ui,
                                Icon::Check,
                                "no diagnostics",
                                Some("Packages loaded cleanly."),
                                false,
                            );
                        }
                        for d in &self.frame.diagnostics {
                            ui.label(RichText::new(d).monospace().small().color(theme::text2()));
                            ui.add_space(2.0);
                        }
                    });
            });
    }

    /// The keys help, or the projects to focus.
    fn overlay(&mut self, ctx: &egui::Context) {
        let Some(overlay) = &self.frame.overlay else {
            self.group_name = None;
            return;
        };
        let name = &mut self.group_name;
        let mut sent = Vec::new();
        egui::Modal::new(egui::Id::unique("scripted-overlay"))
            .frame(c::surface(None).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                match overlay {
                    Overlay::Help(rows) => {
                        c::section_title(ui, "Keys", None);
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .max_height(420.0)
                            .show(ui, |ui| {
                                egui::Grid::new("scripted-help").show(ui, |ui| {
                                    for (key, help) in rows {
                                        ui.label(RichText::new(key).monospace());
                                        ui.label(RichText::new(help).color(theme::text2()));
                                        ui.end_row();
                                    }
                                });
                            });
                    }
                    Overlay::Focus(dialog) => {
                        c::section_title(ui, "Focus projects", None);
                        ui.add_space(8.0);
                        focus_dialog(ui, dialog, name, &mut sent);
                    }
                }
            });
        for c in sent {
            self.send(c);
        }
    }

    fn confirm(&self, ctx: &egui::Context) {
        let Some(c) = &self.frame.confirm else {
            return;
        };
        egui::Modal::new(egui::Id::unique("scripted-confirm"))
            .frame(c::surface(None).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.set_width(540.0);
                ui.horizontal(|ui| {
                    let (r, _) =
                        ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(r.center(), 18.0, c::Tone::Warning.soft());
                    icons::paint(ui.painter(), r.shrink(10.0), Icon::Play, theme::yellow());
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("{}?", c.label))
                                .font(egui::FontId::new(16.0, theme::bold())),
                        );
                        ui.label(RichText::new(format!("on {}", c.page)).color(theme::text3()));
                    });
                });
                ui.add_space(14.0);
                if c.effects.is_empty() {
                    ui.label(RichText::new("No recorded effects.").color(theme::text2()));
                } else {
                    c::section_title(ui, "Effects", None);
                    ui.add_space(4.0);
                    for e in &c.effects {
                        ui.horizontal(|ui| {
                            let (r, _) = ui
                                .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            icons::paint(ui.painter(), r, Icon::Check, theme::text3());
                            ui.label(RichText::new(e).color(theme::text2()));
                        });
                    }
                }
                ui.add_space(8.0);
                egui::CollapsingHeader::new(RichText::new("Preview").color(theme::text2())).show(
                    ui,
                    |ui| {
                        egui::Frame::new()
                            .fill(theme::bg1())
                            .corner_radius(theme::R_WIDGET)
                            .inner_margin(10.0)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(260.0)
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(&c.preview).monospace().small());
                                    });
                            });
                    },
                );
                ui.add_space(16.0);
                // A row of its own height: in all that is left it would stay in the middle of
                // the room an open preview took, and keep the dialog that tall.
                let row = egui::vec2(ui.available_width(), 32.0);
                let layout = egui::Layout::right_to_left(egui::Align::Center);
                ui.allocate_ui_with_layout(row, layout, |ui| {
                    if ui
                        .add(c::Button::primary(&c.label).icon(Icon::Check))
                        .clicked()
                    {
                        self.send(Command::Confirm(true));
                    }
                    ui.add(c::Kbd("y", false));
                    ui.add_space(8.0);
                    if ui.add(c::Button::new("Go back")).clicked() {
                        self.send(Command::Confirm(false));
                    }
                    ui.add(c::Kbd("n", false));
                });
            });
    }
}

/// What runs right now, above the toasts for as long as it does.
fn progress_pill(ui: &mut Ui, text: &str) {
    egui::Frame::new()
        .fill(theme::bg3())
        .stroke(egui::Stroke::new(1.0, theme::line_hi()))
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(text).color(theme::text()));
            });
        });
}

fn spawn(command: &[std::ffi::OsString]) -> Option<()> {
    let (program, args) = command.split_first()?;
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()
        .map(|_| ())
}

impl eframe::App for ScriptedApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.window(ui);
    }
}

impl ScriptedApp {
    /// Draws the whole window.
    #[allow(clippy::too_many_lines, reason = "one frame, top to bottom")]
    pub fn window(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.arrive(ctx.input(|i| i.time));
        self.keys(&ctx);
        self.workflows.pump();
        let held = self.workflows.holds_window(&ctx);
        self.terminal.follow(&ctx, held);
        if let Some(id) = self.workflows.take_session() {
            self.terminal.show_agent(&ctx, id);
        }
        if let Some(dir) = self.terminal.take_wanted_shell() {
            self.send(Command::OpenShell(dir));
        }
        for n in self.terminal.take_notes() {
            self.send(match n {
                Note::Did(t) => Command::Say(Level::Info, t),
                Note::Failed(t) => Command::Say(Level::Error, t),
            });
        }
        let narrow = ctx.animate_bool_with_time_and_easing(
            egui::Id::unique("nav-collapse"),
            self.nav_collapsed,
            0.2,
            ease_out,
        );
        egui::Panel::left("scripted-nav")
            .resizable(false)
            .show_separator_line(false)
            .exact_size(NAV_WIDE + (NAV_NARROW - NAV_WIDE) * narrow)
            .frame(egui::Frame::new().fill(theme::bg0()))
            .show(ui, |ui| self.nav(ui));
        egui::Panel::top("scripted-header")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::bg1())
                    .inner_margin(egui::Margin::symmetric(16, 0)),
            )
            .show(ui, |ui| self.header(ui));
        self.diagnostics(ui);
        if self.terminal_panel(ui) {
            self.over(&ctx);
            return;
        }
        let now = ctx.input(|i| i.time);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::bg1())
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 4,
                        bottom: 12,
                    }),
            )
            .show(ui, |ui| {
                if self.workflows.is_open() {
                    self.workflows.show(ui);
                    return;
                }
                let size = ui.available_size().round();
                if size != self.body_size {
                    self.body_size = size;
                    self.send(Command::Resize {
                        width: size.x,
                        height: size.y,
                    });
                }
                match &self.frame.body {
                    // A loaded page is there within a frame or two: no flash of a spinner.
                    Body::Loading
                        if self
                            .going
                            .as_ref()
                            .and_then(|g| g.since)
                            .is_some_and(|s| now - s < SAY_LOADING_SECS) =>
                    {
                        ctx.request_repaint();
                    }
                    Body::Loading => {
                        let c = ui.max_rect().center();
                        icons::spinner(
                            ui.painter(),
                            c - egui::vec2(0.0, 14.0),
                            14.0,
                            theme::text2(),
                            now,
                        );
                        ui.painter().text(
                            c + egui::vec2(0.0, 18.0),
                            egui::Align2::CENTER_TOP,
                            "Loading",
                            theme::ui_font(13.0),
                            theme::text3(),
                        );
                        ctx.request_repaint();
                    }
                    Body::None => {
                        ui.centered_and_justified(|ui| {
                            ui.label(RichText::new(vett_view::NO_PACKAGES).color(theme::text3()));
                        });
                    }
                    Body::Error(e) => {
                        ui.label(RichText::new(e).monospace().color(theme::red()));
                    }
                    Body::Tree(t) => {
                        let t = t.clone();
                        let mut out = Vec::new();
                        let mut cx = Cx {
                            frame: &self.frame,
                            forms: &mut self.forms,
                            out: &mut out,
                            now: jiff::Timestamp::now(),
                        };
                        render::widget(ui, &t, &mut cx);
                        for c in out {
                            self.send(c);
                        }
                    }
                }
            });
        self.over(&ctx);
    }

    /// What lies over the page.
    fn over(&mut self, ctx: &egui::Context) {
        self.toasts(ctx);
        self.confirm(ctx);
        self.overlay(ctx);
        self.workflows.question(ctx);
        self.terminal.question(ctx);
    }

    /// Gives the agents running in the daemon their tabs in the terminal.
    pub fn follow_agents(&mut self, ctx: &egui::Context, sessions: vett_session::Client) {
        self.terminal.follow_agents(ctx, sessions);
    }

    /// Asks the daemon for workflows and their runs from now on.
    pub fn follow_workflows(&mut self, ctx: &egui::Context, client: vett_client::Client) {
        self.workflows.follow(ctx, client);
    }

    /// The terminal, when it is open. `true` when it took the whole page.
    fn terminal_panel(&mut self, ui: &mut Ui) -> bool {
        let frame = egui::Frame::new()
            .fill(theme::bg1())
            .inner_margin(egui::Margin {
                left: 16,
                right: 16,
                top: 2,
                bottom: 12,
            });
        if self.terminal.fills() {
            let all = egui::CentralPanel::default().frame(frame);
            all.show(ui, |ui| self.terminal.show(ui));
            return true;
        }
        if self.terminal.is_open() {
            egui::Panel::bottom("scripted-terminal")
                .resizable(true)
                .default_size(320.0)
                .min_size(120.0)
                .frame(frame)
                .show(ui, |ui| self.terminal.show(ui));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vett_protocol::TabId;
    use vett_view::Embedding;

    struct Window {
        app: ScriptedApp,
        ctx: egui::Context,
        sent: tokio::sync::mpsc::UnboundedReceiver<Command>,
        session: std::sync::mpsc::Sender<ToUi>,
        time: f64,
        events: Vec<egui::Event>,
        height: f32,
        /// The texts last drawn, topmost first, without those cut away.
        at: Vec<(String, egui::Pos2)>,
    }

    /// The bar `one two`; `one` is shown and has the pages `one` and `more`.
    fn page(active: &str, text: &str) -> ToUi {
        let slot = if active == "more" { "one" } else { active };
        let mut f = Frame {
            status: Status::Connected,
            tabs: ["one", "two"]
                .map(|t| (t.into(), t.to_uppercase()))
                .to_vec(),
            active: Some(active.into()),
            slot: Some(slot.into()),
            ..Frame::default()
        };
        if slot == "one" {
            f.pages.pages = ["one", "more"].map(|t| (t.into(), t.to_owned())).to_vec();
            f.pages.shown = usize::from(active == "more");
        }
        let tree = serde_json::json!({ "type": "text", "text": text });
        f.body = Body::Tree(serde_json::from_value(tree).unwrap());
        ToUi::Frame(Box::new(f))
    }

    impl Window {
        fn new() -> Self {
            let (commands, sent) = tokio::sync::mpsc::unbounded_channel();
            let (session, updates) = std::sync::mpsc::channel();
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            let app = ScriptedApp::new(Bridge { commands, updates });
            let mut w = Window {
                app,
                ctx,
                sent,
                session,
                time: 0.0,
                events: Vec::new(),
                height: 800.0,
                at: Vec::new(),
            };
            w.session.send(page("one", "first page")).unwrap();
            w.draw(0.0);
            w
        }

        /// The texts on screen `secs` later.
        fn draw(&mut self, secs: f64) -> Vec<String> {
            self.time += secs;
            let size = egui::vec2(1280.0, self.height);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(self.time),
                events: std::mem::take(&mut self.events),
                ..Default::default()
            };
            let app = &mut self.app;
            let mut o = self.ctx.run_ui(input, |ui| app.window(ui));
            o.textures_delta.clear();
            let mut out = Vec::new();
            self.at.clear();
            let shapes = o.shapes.into_iter();
            let mut left: Vec<_> = shapes.map(|s| (s.clip_rect, s.shape)).collect();
            while let Some((clip, s)) = left.pop() {
                match s {
                    egui::Shape::Text(t) => {
                        let text = t.galley.text().to_owned();
                        let middle = t.visual_bounding_rect().center();
                        if clip.contains(middle) {
                            self.at.push((text.clone(), middle));
                        }
                        out.push(text);
                    }
                    egui::Shape::Vec(v) => left.extend(v.into_iter().map(|s| (clip, s))),
                    _ => {}
                }
            }
            out
        }

        fn input(&mut self, events: Vec<egui::Event>) {
            self.events = events;
            self.draw(0.02);
        }

        /// The middle of the last drawn text `t`.
        fn find(&mut self, t: &str) -> Option<egui::Pos2> {
            self.draw(0.02);
            self.at.iter().find(|(x, _)| x == t).map(|(_, at)| *at)
        }

        /// What the session was told since, but for the window's size.
        fn commands(&mut self) -> Vec<Command> {
            let all = std::iter::from_fn(|| self.sent.try_recv().ok());
            all.filter(|c| !matches!(c, Command::Resize { .. }))
                .collect()
        }

        fn shows(&mut self, secs: f64, text: &str) -> bool {
            self.draw(secs).iter().any(|t| t == text)
        }
    }

    #[test]
    fn a_click_on_a_tab_shows_at_once_and_says_loading_while_it_waits() {
        let mut w = Window::new();
        w.app.go(&TabId::from("two"));
        assert!(!w.shows(0.0, "first page"), "the old page is gone");
        assert_eq!(w.app.frame.slot, Some("two".into()), "highlighted");
        // Not for the blink a loaded page takes.
        assert!(!w.shows(0.01, "Loading"));
        assert!(w.shows(0.2, "Loading"));
        // A frame of before the click changes nothing.
        w.session.send(page("one", "first page")).unwrap();
        assert!(!w.shows(0.0, "first page"));
        assert_eq!(w.app.frame.slot, Some("two".into()));
        w.session.send(page("two", "second page")).unwrap();
        assert!(w.shows(0.0, "second page"));
        let went = std::iter::from_fn(|| w.sent.try_recv().ok());
        let went = went.filter(|c| matches!(c, Command::SelectTab(_))).count();
        assert_eq!(went, 1);
    }

    #[test]
    fn a_page_of_the_tab_is_highlighted_at_once_too() {
        let mut w = Window::new();
        w.app.go(&TabId::from("more"));
        w.draw(0.0);
        assert_eq!(w.app.frame.slot, Some("one".into()));
        assert_eq!(w.app.frame.pages.shown, 1);
        w.app.go(&TabId::from("one"));
        w.session.send(page("more", "more page")).unwrap();
        assert!(!w.shows(0.0, "more page"), "clicked on since");
        w.session.send(page("one", "first page")).unwrap();
        assert!(w.shows(0.0, "first page"));
    }

    #[test]
    fn a_click_that_leads_nowhere_gives_the_page_back() {
        let mut w = Window::new();
        w.app.go(&TabId::from("two"));
        w.draw(0.0);
        w.session.send(page("one", "first page")).unwrap();
        assert!(!w.shows(1.0, "first page"));
        assert!(w.shows(GIVE_UP_SECS, "first page"));
    }

    /// Clicks the text `t` and returns the commands that follow.
    fn click(w: &mut Window, t: &str) -> Vec<Command> {
        let at = w.find(t).unwrap_or_else(|| panic!("no `{t}`"));
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        w.input(vec![egui::Event::PointerMoved(at), button(true)]);
        w.input(vec![button(false)]);
        w.commands()
    }

    fn press(w: &mut Window, key: egui::Key, text: &str) -> Vec<Command> {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut events = vec![event(true)];
        if !text.is_empty() {
            events.push(egui::Event::Text(text.into()));
        }
        events.push(event(false));
        w.input(events);
        w.commands()
    }

    #[test]
    fn the_focus_dialog_is_used_by_mouse_and_keyboard() {
        use vett_view::Focus;
        let shop = vett_api::FocusGroupDto {
            id: "1".into(),
            name: "Shop".into(),
            projects: vec!["api".into()],
        };
        let all = ["api".to_owned(), "web".to_owned()];
        let draw = |w: &mut Window, d: &vett_view::FocusDialog| {
            let ToUi::Frame(mut f) = page("one", "first page") else {
                panic!()
            };
            f.overlay = Some(Overlay::Focus(d.clone()));
            w.session.send(ToUi::Frame(f)).unwrap();
            // A modal takes a frame to find its place.
            w.draw(0.0);
            w.draw(1.0)
        };
        let key = |k: &str| Command::Key(k.into());
        let mut w = Window::new();
        let mut d = vett_view::FocusDialog::new(&[shop], &all, &Focus::default());
        let texts = draw(&mut w, &d);
        for t in ["Groups", "Projects", "Shop: api", "[ ] web", "Rename…"] {
            assert!(texts.iter().any(|x| x == t), "{t}: {texts:?}");
        }
        assert_eq!(click(&mut w, "[ ] web"), [Command::PickFocus(2)]);
        assert_eq!(click(&mut w, "Delete…"), [key("d")]);
        d.key("d");
        draw(&mut w, &d);
        assert_eq!(click(&mut w, "Delete"), [key("y")]);
        d.key("esc");
        d.key("r");
        draw(&mut w, &d);
        // What is typed goes to the name, not to the shortcuts.
        assert_eq!(press(&mut w, egui::Key::S, "s"), []);
        assert_eq!(
            press(&mut w, egui::Key::Enter, ""),
            [Command::GroupName("Shops".into()), key("enter")]
        );
        // Refused: what was typed stays, and the field still has the keyboard.
        draw(&mut w, &d);
        assert_eq!(press(&mut w, egui::Key::X, "x"), []);
        assert_eq!(
            click(&mut w, "Save"),
            [Command::GroupName("Shopsx".into()), key("enter")]
        );
        assert_eq!(press(&mut w, egui::Key::Escape, ""), [key("esc")]);
        // Back in the list, the shortcuts work again.
        d.key("esc");
        draw(&mut w, &d);
        assert_eq!(press(&mut w, egui::Key::J, "j"), [key("j")]);
    }

    /// Closing the preview gives the dialog back as it was.
    #[test]
    fn the_preview_of_a_question_opens_and_closes() {
        let mut w = Window::new();
        let ToUi::Frame(mut f) = page("one", "first page") else {
            panic!()
        };
        f.confirm = Some(crate::scripted::shell::Confirmation {
            tab: "one".into(),
            action: "post".into(),
            label: "Post review".into(),
            page: "Drafts".into(),
            effects: vec!["review.post: posts the review".into()],
            preview: "a line of the draft\n".repeat(30),
            token: None,
            form: None,
            launch: None,
        });
        w.session.send(ToUi::Frame(f)).unwrap();
        for t in 0..3 {
            w.draw(f64::from(t));
        }
        let places = |w: &mut Window| {
            ["Post review?", "Preview", "Post review", "Go back"].map(|t| w.find(t))
        };
        let before = places(&mut w);
        assert!(before.iter().all(Option::is_some), "{before:?}");
        click(&mut w, "Preview");
        for t in 3..8 {
            w.draw(f64::from(t));
        }
        let open = places(&mut w);
        assert!(open[2].unwrap().y > before[2].unwrap().y + 50.0, "{open:?}");
        click(&mut w, "Preview");
        for t in 8..13 {
            w.draw(f64::from(t));
        }
        assert_eq!(places(&mut w), before);
        // The keys still answer it.
        assert_eq!(press(&mut w, egui::Key::Y, "y"), [Command::Key("y".into())]);
    }

    #[test]
    fn the_header_names_the_group_and_chooses_another() {
        let mut w = Window::new();
        let ToUi::Frame(mut f) = page("one", "first page") else {
            panic!()
        };
        f.projects = vec!["api".into(), "web".into()];
        f.focus = vec!["api".into()];
        f.focus_group = Some("Shop".into());
        f.groups = [("1", "Shop", "api"), ("2", "Site", "web")]
            .map(|(id, name, p)| vett_api::FocusGroupDto {
                id: id.into(),
                name: name.into(),
                projects: vec![p.into()],
            })
            .to_vec();
        w.session.send(ToUi::Frame(f)).unwrap();
        w.draw(0.0);
        click(&mut w, "Shop");
        w.draw(1.0);
        assert_eq!(click(&mut w, "Site"), [Command::FocusGroup("2".into())]);
        if w.find("Groups…").is_none() {
            click(&mut w, "Shop");
            w.draw(1.0);
        }
        assert_eq!(click(&mut w, "Groups…"), [Command::OpenFocus]);
    }

    /// A session that repeats what it reads, shown in the window's terminal.
    fn with_terminal() -> Window {
        let mut w = Window::new();
        let e = Embedding::Shell(vett_launch::Embedded {
            title: "fix-login".into(),
            cwd: std::env::temp_dir(),
            argv: ["sh", "-c", "while read l; do echo \"got $l\"; done"]
                .map(Into::into)
                .to_vec(),
            shell: false,
        });
        w.session.send(ToUi::Terminal(e)).unwrap();
        w.draw(0.1);
        w.draw(0.1);
        w.commands();
        w
    }

    fn until(w: &mut Window, text: &str) {
        let start = std::time::Instant::now();
        while !w.draw(0.02).iter().any(|t| t.contains(text)) {
            assert!(start.elapsed() < Duration::from_secs(20), "no `{text}`");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn backtick(w: &mut Window) {
        let key = egui::Event::Key {
            key: egui::Key::Backtick,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        };
        w.input(vec![key]);
        w.draw(0.1);
    }

    #[test]
    fn the_terminal_takes_every_key_while_it_has_the_keyboard() {
        let mut w = with_terminal();
        assert!(w.shows(0.0, "first page"), "the page stays above it");
        for (key, text) in [(egui::Key::Q, "q"), (egui::Key::J, "j")] {
            assert_eq!(press(&mut w, key, text), [], "not for the page");
        }
        // Tab is its program's too: the keyboard does not move on.
        press(&mut w, egui::Key::Tab, "");
        press(&mut w, egui::Key::Z, "z");
        assert_eq!(press(&mut w, egui::Key::Enter, ""), []);
        until(&mut w, "got qj");
        // A click on the page gives the keys back to it.
        click(&mut w, "first page");
        assert_eq!(press(&mut w, egui::Key::J, "j"), [Command::Key("j".into())]);
        backtick(&mut w);
        assert_eq!(press(&mut w, egui::Key::J, "j"), [], "back to it");
        backtick(&mut w);
        assert!(!w.shows(0.0, "fix-login"), "hidden");
        assert_eq!(press(&mut w, egui::Key::J, "j"), [Command::Key("j".into())]);
        backtick(&mut w);
        assert!(w.shows(0.0, "fix-login"), "still running");
    }

    #[test]
    fn the_header_says_there_is_a_newer_vett_and_why_the_machine_is_awake() {
        let mut w = Window::new();
        let has = |w: &mut Window, text: &str| w.draw(0.1).iter().any(|t| t == text);
        assert!(!has(&mut w, "Awake"));
        w.app.frame.status = Status::Connected;
        w.app.frame.standing = vett_view::Standing {
            update: Some("9.9.9".into()),
            restarts: false,
            awake: Some("1 review running".into()),
        };
        assert!(has(&mut w, "vett 9.9.9") && has(&mut w, "Awake"));
        w.app.frame.standing.restarts = true;
        assert!(has(&mut w, "restart pending") && !has(&mut w, "vett 9.9.9"));
        // What an app without a daemon knew of it is old.
        w.app.frame.status = Status::Connecting {
            attempt: 1,
            error: None,
        };
        assert!(!has(&mut w, "Awake"));
    }

    #[test]
    fn in_a_low_window_the_tabs_stop_above_the_footer() {
        let mut w = Window::new();
        let names: Vec<String> = (0..12).map(|i| format!("tab {i}")).collect();
        let tab = |n: &String| (n.as_str().into(), n.clone());
        w.app.frame.tabs = names.iter().map(tab).collect();
        w.height = 400.0;
        w.draw(0.1);
        let footer = w.find("Terminal").unwrap().y;
        let shown: Vec<_> = names.iter().filter_map(|n| w.find(n)).collect();
        assert!(shown.len() > 2 && shown.len() < 12, "{shown:?}");
        assert!(shown.iter().all(|at| at.y < footer - 15.0), "{shown:?}");
    }

    #[test]
    fn its_button_shows_and_hides_the_terminal() {
        let mut w = with_terminal();
        for open in [false, true, false] {
            click(&mut w, "Terminal");
            assert_eq!(w.app.terminal.is_open(), open);
        }
    }

    #[test]
    fn workflows_are_above_the_terminal_and_a_tab_leaves_them() {
        let mut w = Window::new();
        w.commands();
        let (at, terminal) = (w.find("Workflows").unwrap(), w.find("Terminal").unwrap());
        assert!(at.y < terminal.y && terminal.y - at.y < 45.0);
        click(&mut w, "Workflows");
        w.draw(1.0);
        assert!(w.app.workflows.is_open() && !w.shows(0.1, "first page"));
        // Not for the page out of sight.
        assert_eq!(press(&mut w, egui::Key::D, "d"), []);
        // The session's word on the same page changes nothing.
        w.session.send(page("one", "first page")).unwrap();
        assert!(!w.shows(0.1, "first page"));
        click(&mut w, "ONE");
        assert!(!w.app.workflows.is_open() && w.shows(0.1, "first page"));
        click(&mut w, "Workflows");
        // A page that something else opened is to be seen.
        w.session.send(page("two", "second page")).unwrap();
        assert!(w.shows(0.1, "second page"));
    }

    #[test]
    fn the_session_of_a_step_is_shown_in_the_terminal() {
        let (host, client, _dir) = agents();
        let mut w = Window::new();
        w.app.follow_agents(&w.ctx.clone(), client.clone());
        client.start(agent("other", "echo other; read a")).unwrap();
        let (step, _) = client
            .start(agent("step", "echo at the step; read a"))
            .unwrap();
        w.app.terminal.show_agent(&w.ctx.clone(), step.id);
        until(&mut w, "at the step");
        assert!(w.app.terminal.is_open());
        host.stop_all();
    }

    /// The daemon's side of agent sessions, on a socket of its own.
    fn agents() -> (
        std::sync::Arc<vett_session::host::Host>,
        vett_session::Client,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let host = vett_session::host::Host::new(None);
        let serving = host.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let host = serving.clone();
                std::thread::spawn(move || host.serve(stream));
            }
        });
        (host, vett_session::Client::new(socket), dir)
    }

    fn agent(title: &str, script: &str) -> vett_session::Start {
        vett_session::Start {
            title: title.into(),
            cwd: std::env::temp_dir(),
            command: ["sh", "-c", script].map(Into::into).to_vec(),
            env: vett_session::environment(),
            ..vett_session::Start::default()
        }
    }

    #[test]
    fn an_agent_in_the_daemon_is_shown_and_outlives_the_window() {
        let (host, client, _dir) = agents();
        let script = "echo ready; while read l; do echo \"got $l\"; done";
        let mut w = Window::new();
        w.app.follow_agents(&w.ctx.clone(), client.clone());
        // Launched here, it is gone to at once.
        let (session, _) = client.start(agent("fix-login", script)).unwrap();
        let open = ToUi::Terminal(Embedding::Agent(session));
        w.session.send(open).unwrap();
        until(&mut w, "ready");
        w.commands();
        press(&mut w, egui::Key::X, "x");
        press(&mut w, egui::Key::Enter, "");
        until(&mut w, "got x");
        // One launched elsewhere gets a tab, and the shown one stays.
        client.start(agent("other-task", "read a")).unwrap();
        until(&mut w, "other-task");
        until(&mut w, "got x");
        drop(w);

        assert_eq!(host.at_work().len(), 2);
        let mut again = Window::new();
        again.app.follow_agents(&again.ctx.clone(), client);
        let start = std::time::Instant::now();
        while !again.app.terminal.has_tabs() {
            assert!(start.elapsed() < Duration::from_secs(20), "not found again");
            again.draw(0.02);
        }
        click(&mut again, "Terminal");
        until(&mut again, "got x");
        host.stop_all();
        until(&mut again, "ended (");
    }

    #[test]
    fn a_session_at_work_is_not_stopped_without_asking() {
        let mut w = with_terminal();
        let close = |w: &mut Window| {
            let pos = w.find("fix-login").unwrap();
            for pressed in [true, false] {
                let button = egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Middle,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                w.input(vec![egui::Event::PointerMoved(pos), button]);
            }
            w.draw(0.1);
        };
        close(&mut w);
        assert!(w.shows(0.1, "Close the session?"));
        assert_eq!(press(&mut w, egui::Key::N, "n"), [], "an answer, no key");
        assert!(!w.shows(0.1, "Close the session?"));
        close(&mut w);
        press(&mut w, egui::Key::Y, "y");
        assert!(!w.shows(0.1, "fix-login"));
        assert_eq!(press(&mut w, egui::Key::J, "j"), [Command::Key("j".into())]);
    }

    #[test]
    fn a_new_shell_is_asked_for_as_only_the_session_knows_which() {
        let mut w = Window::new();
        w.commands();
        backtick(&mut w);
        let asked = w.commands();
        assert!(matches!(&asked[..], [Command::OpenShell(_)]), "{asked:?}");
        assert!(!w.app.terminal.is_open(), "there is nothing to show yet");
    }

    #[test]
    fn a_session_that_cannot_start_says_so() {
        let mut w = Window::new();
        w.commands();
        let e = vett_launch::Embedded::shell("/no/such/dir".into(), vec!["sh".into()]);
        w.session.send(ToUi::Terminal(Embedding::Shell(e))).unwrap();
        w.draw(0.1);
        let said = "cannot open dir in the terminal: /no/such/dir does not exist";
        assert_eq!(w.commands(), [Command::Say(Level::Error, said.into())]);
        assert!(!w.app.terminal.is_open());
    }

    #[test]
    fn the_page_already_shown_stays() {
        let mut w = Window::new();
        w.app.go(&TabId::from("one"));
        assert!(w.shows(0.0, "first page"));
    }
}
