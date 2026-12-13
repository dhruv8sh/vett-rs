//! The window: an activity bar and a sidebar of views, the current view drawn by the TUI app
//! on a canvas (keys, clicks and the wheel passed through), a command palette and toasts.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Key, Layout, Margin, Modifiers, RichText, Sense,
    Stroke, vec2,
};
use vett_tui::app::ViewId;
use vett_tui::msg::{Connection, Msg};

use crate::canvas::Canvas;
use crate::engine::Engine;
use crate::input;
use crate::palette::{self, Action};
use crate::theme;

const TOAST_FOR: Duration = Duration::from_secs(4);

struct Toast {
    text: String,
    error: bool,
    at: Instant,
}

#[derive(Default)]
struct Palette {
    open: bool,
    query: String,
    cursor: usize,
}

pub struct App {
    engine: Engine,
    canvas: Canvas,
    sidebar: bool,
    palette: Palette,
    toasts: Vec<Toast>,
    /// When the app's last status message was set, so each shows as one toast.
    seen_status: Option<Instant>,
}

impl App {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            canvas: Canvas::new(),
            sidebar: true,
            palette: Palette::default(),
            toasts: Vec::new(),
            seen_status: None,
        }
    }

    fn run(&mut self, action: Action) {
        match action {
            // Like the view's number key: never under a dialog.
            Action::View(v) => {
                if self.engine.app.modal.is_none() {
                    self.engine.app.view = v;
                }
            }
            Action::Key(k) => self.engine.send(Msg::Key(k)),
            Action::ToggleSidebar => self.sidebar = !self.sidebar,
        }
    }

    /// The window's own shortcuts, then every other key to the TUI app (none while the
    /// palette is open: it takes the keyboard).
    fn keys(&mut self, ctx: &egui::Context) {
        let palette_key = |i: &mut egui::InputState| {
            i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::P)
                || i.consume_key(Modifiers::COMMAND, Key::K)
        };
        if ctx.input_mut(|i| palette_key(i)) {
            self.palette = Palette {
                open: !self.palette.open,
                ..Palette::default()
            };
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
            self.sidebar = !self.sidebar;
        }
        if self.palette.open {
            return;
        }
        for ev in ctx.input(|i| i.events.clone()) {
            match ev {
                egui::Event::Text(s) => {
                    for c in s.chars() {
                        self.engine.send(Msg::Key(input::text(c)));
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if let Some(k) = input::key(key, modifiers) {
                        self.engine.send(Msg::Key(k));
                    }
                }
                egui::Event::Copy => {
                    if let Some(k) = input::key(Key::C, Modifiers::CTRL) {
                        self.engine.send(Msg::Key(k));
                    }
                }
                _ => {}
            }
        }
    }

    /// Turns a new status message of the app into a toast.
    fn collect_toast(&mut self) {
        if let Some(s) = &self.engine.app.status
            && self.seen_status != Some(s.at)
        {
            self.seen_status = Some(s.at);
            self.toasts.push(Toast {
                text: s.text.clone(),
                error: s.error,
                at: Instant::now(),
            });
        }
        self.toasts.retain(|t| t.at.elapsed() < TOAST_FOR);
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn count(&self, view: ViewId) -> Option<usize> {
        let d = &self.engine.app.data;
        match view {
            ViewId::Reviews => d.reviews.as_ref().map(Vec::len),
            ViewId::Prs => d.my_prs.as_ref().map(|l| l.items.len()),
            ViewId::Builds => d.builds.as_ref().map(Vec::len),
            ViewId::Tasks => d.tasks.as_ref().map(Vec::len),
            ViewId::Milestones => d.milestones.as_ref().map(|l| l.items.len()),
            ViewId::Worktrees => d.worktrees.as_ref().map(|w| w.items.len()),
            ViewId::Dashboard | ViewId::Settings => None,
        }
    }

    fn activity_bar(&mut self, ui: &mut egui::Ui) {
        let current = self.engine.app.view;
        ui.add_space(6.0);
        let (logo, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        ui.painter().text(
            logo.center(),
            Align2::CENTER_CENTER,
            "▲",
            egui::FontId::proportional(18.0),
            theme::ACCENT,
        );
        ui.add_space(6.0);
        let mut pick = None;
        for (i, view) in ViewId::ALL.iter().copied().enumerate() {
            let on = view == current;
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
            let p = ui.painter();
            let tile = rect.shrink2(vec2(8.0, 3.0));
            if on {
                p.rect_filled(tile, CornerRadius::same(theme::R_WIDGET), theme::BG3);
                p.rect_filled(
                    egui::Rect::from_min_size(rect.left_top() + vec2(0.0, 10.0), vec2(2.5, 20.0)),
                    CornerRadius::same(2),
                    theme::ACCENT,
                );
            } else if resp.hovered() {
                p.rect_filled(tile, CornerRadius::same(theme::R_WIDGET), theme::BG2);
            }
            p.text(
                tile.center(),
                Align2::CENTER_CENTER,
                icon(view),
                egui::FontId::proportional(17.0),
                if on {
                    theme::ACCENT
                } else if resp.hovered() {
                    theme::TEXT2
                } else {
                    theme::TEXT3
                },
            );
            let tip = format!("{}  ·  {}", view.title(), i + 1);
            if resp.on_hover_text(tip).clicked() {
                pick = Some(view);
            }
        }
        if let Some(v) = pick {
            self.run(Action::View(v));
        }
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.add_space(8.0);
            let r = ui
                .add(
                    egui::Button::new(RichText::new("⌘").size(15.0).color(theme::TEXT3))
                        .frame(false),
                )
                .on_hover_text("Command palette  ·  Ctrl+Shift+P");
            if r.clicked() {
                self.palette = Palette {
                    open: true,
                    ..Palette::default()
                };
            }
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let app = &self.engine.app;
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(theme::strong("vett").size(16.0));
            if let Some(s) = &app.data.status {
                ui.label(RichText::new(&s.version).color(theme::TEXT3).small());
            }
        });
        ui.add_space(8.0);
        theme::section(ui, "VIEWS");
        let current = app.view;
        let mut pick = None;
        for view in ViewId::ALL {
            let on = view == current;
            let count = self.count(view);
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
            let p = ui.painter();
            if on {
                p.rect_filled(
                    rect,
                    CornerRadius::same(theme::R_WIDGET),
                    theme::ACCENT.gamma_multiply(0.12),
                );
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(theme::R_WIDGET), theme::BG2);
            }
            p.text(
                rect.left_center() + vec2(10.0, 0.0),
                Align2::LEFT_CENTER,
                view.title(),
                if on {
                    egui::FontId::new(13.0, theme::bold())
                } else {
                    theme::ui_font(13.0)
                },
                if on { theme::TEXT } else { theme::TEXT2 },
            );
            if let Some(n) = count {
                p.text(
                    rect.right_center() - vec2(10.0, 0.0),
                    Align2::RIGHT_CENTER,
                    n.to_string(),
                    egui::FontId::monospace(11.0),
                    if on { theme::ACCENT } else { theme::TEXT3 },
                );
            }
            if resp.clicked() {
                pick = Some(view);
            }
        }
        daemon_stats(ui, app.data.status.as_ref());
        if let Some(v) = pick {
            self.run(Action::View(v));
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let mut open_palette = false;
        let app = &self.engine.app;
        let (color, label) = match &app.connection {
            Connection::Connecting => (theme::YELLOW, "connecting".to_string()),
            Connection::Connected => (theme::GREEN, "connected".to_string()),
            Connection::Disconnected { reason } => (theme::RED, format!("disconnected · {reason}")),
        };
        ui.horizontal_centered(|ui| {
            ui.label(theme::strong(app.view.title()).size(15.0));
            if app.is_focused() {
                ui.add_space(6.0);
                for l in app.focused_labels() {
                    theme::pill(ui, &l, theme::ACCENT);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(label).color(theme::TEXT2).small());
                theme::dot(ui, color);
                ui.add_space(12.0);
                let chip = ui
                    .add(
                        egui::Button::new(
                            RichText::new("Commands  Ctrl+Shift+P")
                                .color(theme::TEXT3)
                                .small(),
                        )
                        .fill(theme::BG2)
                        .stroke(Stroke::new(1.0, theme::LINE)),
                    )
                    .on_hover_text("? keys · Ctrl+B sidebar");
                if chip.clicked() {
                    open_palette = true;
                }
            });
        });
        if open_palette {
            self.palette = Palette {
                open: true,
                ..Palette::default()
            };
        }
    }

    fn palette(&mut self, ctx: &egui::Context) {
        if !self.palette.open {
            return;
        }
        let items = palette::items();
        let mut chosen = None;
        let mut close = false;
        egui::Area::new(egui::Id::unique("palette"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 80.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(460.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.palette.query)
                                .hint_text("Type a command or view…")
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        edit.request_focus();
                        let hits = palette::filter(&items, &self.palette.query);
                        let n = hits.len();
                        if edit.changed() {
                            self.palette.cursor = 0;
                        }
                        ui.input(|i| {
                            if i.key_pressed(Key::ArrowDown) && n > 0 {
                                self.palette.cursor = (self.palette.cursor + 1) % n;
                            }
                            if i.key_pressed(Key::ArrowUp) && n > 0 {
                                self.palette.cursor = (self.palette.cursor + n - 1) % n;
                            }
                            if i.key_pressed(Key::Escape) {
                                close = true;
                            }
                            if i.key_pressed(Key::Enter) {
                                chosen = hits.get(self.palette.cursor).map(|h| h.action);
                            }
                        });
                        ui.add_space(4.0);
                        for (i, item) in hits.iter().enumerate() {
                            let on = i == self.palette.cursor;
                            let (rect, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 28.0),
                                Sense::click(),
                            );
                            let p = ui.painter();
                            if on {
                                p.rect_filled(
                                    rect,
                                    CornerRadius::same(theme::R_WIDGET),
                                    theme::ACCENT.gamma_multiply(0.16),
                                );
                            } else if resp.hovered() {
                                p.rect_filled(
                                    rect,
                                    CornerRadius::same(theme::R_WIDGET),
                                    theme::BG3,
                                );
                            }
                            p.text(
                                rect.left_center() + vec2(10.0, 0.0),
                                Align2::LEFT_CENTER,
                                &item.label,
                                theme::ui_font(13.0),
                                if on { theme::TEXT } else { theme::TEXT2 },
                            );
                            p.text(
                                rect.right_center() - vec2(10.0, 0.0),
                                Align2::RIGHT_CENTER,
                                item.hint,
                                egui::FontId::monospace(11.0),
                                theme::TEXT3,
                            );
                            if resp.clicked() {
                                chosen = Some(item.action);
                            }
                        }
                        if n == 0 {
                            ui.label(RichText::new("No matching commands").color(theme::TEXT3));
                        }
                    });
            });
        if let Some(a) = chosen {
            self.palette.open = false;
            self.run(a);
        } else if close {
            self.palette.open = false;
        }
    }

    fn toasts(&self, ctx: &egui::Context) {
        for (i, t) in self.toasts.iter().rev().enumerate() {
            let age = t.at.elapsed().as_secs_f32();
            let fade = (TOAST_FOR.as_secs_f32() - age).clamp(0.0, 0.4) / 0.4;
            let color = if t.error { theme::RED } else { theme::GREEN };
            #[allow(clippy::cast_precision_loss)]
            let y = 56.0 + i as f32 * 52.0;
            egui::Area::new(egui::Id::unique(("toast", i)))
                .order(egui::Order::Tooltip)
                .anchor(Align2::RIGHT_TOP, vec2(-16.0, y))
                .interactable(false)
                .show(ctx, |ui| {
                    ui.set_opacity(fade);
                    egui::Frame::popup(ui.style())
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(380.0);
                            ui.horizontal(|ui| {
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(3.0, 18.0), Sense::hover());
                                ui.painter().rect_filled(r, CornerRadius::same(2), color);
                                ui.add(
                                    egui::Label::new(RichText::new(&t.text).color(theme::TEXT))
                                        .wrap(),
                                );
                            });
                        });
                });
        }
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// The daemon's queue counts, under the views.
fn daemon_stats(ui: &mut egui::Ui, status: Option<&vett_api::StatusDto>) {
    let Some(s) = status else { return };
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(14.0);
    theme::section(ui, "DAEMON");
    let row = |ui: &mut egui::Ui, k: &str, v: String, c: Color32| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(k).color(theme::TEXT3).small());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(v)
                        .color(c)
                        .font(egui::FontId::monospace(11.0)),
                );
            });
        });
    };
    let busy = |n: usize| if n > 0 { theme::YELLOW } else { theme::TEXT3 };
    row(
        ui,
        "builds running",
        s.builds_running.to_string(),
        busy(s.builds_running),
    );
    row(
        ui,
        "builds queued",
        s.builds_queued.to_string(),
        busy(s.builds_queued),
    );
    row(
        ui,
        "reviews running",
        s.reviews_running.to_string(),
        busy(s.reviews_running),
    );
    row(
        ui,
        "reviews queued",
        s.reviews_queued.to_string(),
        busy(s.reviews_queued),
    );
    row(
        ui,
        "drafted",
        s.reviews_drafted.to_string(),
        if s.reviews_drafted > 0 {
            theme::ACCENT
        } else {
            theme::TEXT3
        },
    );
    row(ui, "pid", s.pid.to_string(), theme::TEXT3);
}

fn icon(view: ViewId) -> &'static str {
    match view {
        ViewId::Dashboard => "◆",
        ViewId::Reviews => "◎",
        ViewId::Prs => "⇄",
        ViewId::Builds => "▣",
        ViewId::Tasks => "☰",
        ViewId::Milestones => "⚑",
        ViewId::Worktrees => "⎇",
        ViewId::Settings => "⚙",
    }
}

fn frame(fill: Color32, x: i8, y: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(x, y))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.keys(&ctx);
        let next = self.engine.pump();
        self.collect_toast();
        if self.engine.app.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(next);

        egui::Panel::left("activity")
            .exact_size(52.0)
            .frame(frame(theme::BG0, 0, 0).stroke(Stroke::new(1.0, theme::LINE)))
            .show(ui, |ui| self.activity_bar(ui));
        if self.sidebar {
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(210.0)
                .size_range(170.0..=320.0)
                .frame(frame(theme::BG1, 12, 0).stroke(Stroke::new(1.0, theme::LINE)))
                .show(ui, |ui| self.sidebar(ui));
        }
        egui::Panel::top("header")
            .exact_size(44.0)
            .frame(frame(theme::BG0, 16, 0))
            .show(ui, |ui| self.header(ui));
        egui::CentralPanel::default()
            .frame(frame(theme::BG0, 12, 4))
            .show(ui, |ui| {
                // The TUI's tab row and focus bar are drawn natively.
                let skip = 1 + u16::from(self.engine.app.is_focused());
                self.canvas.show(ui, &mut self.engine, skip);
            });
        self.palette(&ctx);
        self.toasts(&ctx);
    }
}
