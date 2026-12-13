//! The window: a top bar, a sidebar with every TUI view, and the current view drawn by the
//! TUI app itself on a canvas, with keys, clicks and the wheel passed through.

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke};
use vett_tui::app::ViewId;
use vett_tui::msg::{Connection, Msg};

use crate::canvas::Canvas;
use crate::engine::Engine;
use crate::input;
use crate::theme;

pub struct App {
    engine: Engine,
    canvas: Canvas,
}

impl App {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            canvas: Canvas::new(),
        }
    }

    /// Every key and typed character goes to the TUI app, which owns all shortcuts.
    fn keys(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        for ev in events {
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
                    self.engine.send(Msg::Key(
                        input::key(egui::Key::C, egui::Modifiers::CTRL).expect("ctrl-c maps"),
                    ));
                }
                _ => {}
            }
        }
    }

    fn top_bar(&self, ui: &mut egui::Ui) {
        let app = &self.engine.app;
        let (color, label) = match &app.connection {
            Connection::Connecting => (theme::YELLOW, "connecting".to_string()),
            Connection::Connected => (theme::GREEN, "connected".to_string()),
            Connection::Disconnected { reason } => (theme::RED, format!("disconnected · {reason}")),
        };
        ui.horizontal_centered(|ui| {
            ui.label(theme::strong("▲ vett").color(theme::ACCENT).size(15.0));
            ui.add_space(6.0);
            ui.label(
                RichText::new(app.view.title())
                    .color(theme::TEXT)
                    .size(14.0),
            );
            ui.add_space(12.0);
            theme::dot(ui, color);
            ui.label(RichText::new(label).color(theme::DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(s) = &app.data.status {
                    ui.label(
                        RichText::new(format!("vettd {} · pid {}", s.version, s.pid))
                            .color(theme::FAINT),
                    );
                    ui.add_space(8.0);
                    let stats = [
                        ("builds", s.builds_running, s.builds_queued),
                        ("reviews", s.reviews_running, s.reviews_queued),
                    ];
                    for (what, running, queued) in stats {
                        if running + queued > 0 {
                            theme::pill(ui, &format!("{what} {running}▶ {queued}⏸"), theme::YELLOW);
                        }
                    }
                    if s.reviews_drafted > 0 {
                        theme::pill(ui, &format!("{} drafted", s.reviews_drafted), theme::CYAN);
                    }
                }
            });
        });
    }

    /// The count shown beside a view in the sidebar, when it has one worth showing.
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

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        theme::section(ui, "VIEWS");
        ui.add_space(2.0);
        let current = self.engine.app.view;
        let mut pick = None;
        for (i, view) in ViewId::ALL.iter().copied().enumerate() {
            let on = view == current;
            let count = self.count(view);
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
            let p = ui.painter();
            if on {
                p.rect_filled(rect, CornerRadius::same(5), theme::RAISED);
                p.rect_filled(
                    egui::Rect::from_min_size(
                        rect.min + egui::vec2(0.0, 6.0),
                        egui::vec2(3.0, 16.0),
                    ),
                    CornerRadius::same(2),
                    theme::ACCENT,
                );
            } else if resp.hovered() {
                p.rect_filled(rect, CornerRadius::same(5), theme::HOVER);
            }
            let fg = if on { theme::TEXT } else { theme::DIM };
            let mid = rect.left_center();
            p.text(
                mid + egui::vec2(12.0, 0.0),
                egui::Align2::LEFT_CENTER,
                icon(view),
                egui::FontId::monospace(13.0),
                if on { theme::ACCENT } else { theme::FAINT },
            );
            p.text(
                mid + egui::vec2(32.0, 0.0),
                egui::Align2::LEFT_CENTER,
                view.title(),
                egui::FontId::new(
                    13.0,
                    if on {
                        theme::bold()
                    } else {
                        egui::FontFamily::Monospace
                    },
                ),
                fg,
            );
            let right = rect.right_center() - egui::vec2(10.0, 0.0);
            let hint = format!("{}", i + 1);
            if let Some(n) = count {
                p.text(
                    right,
                    egui::Align2::RIGHT_CENTER,
                    n.to_string(),
                    egui::FontId::monospace(11.0),
                    if on { theme::ACCENT } else { theme::FAINT },
                );
            } else {
                p.text(
                    right,
                    egui::Align2::RIGHT_CENTER,
                    hint,
                    egui::FontId::monospace(11.0),
                    theme::FAINT,
                );
            }
            if resp.on_hover_text(format!("key {}", i + 1)).clicked() {
                pick = Some(view);
            }
        }
        // Like pressing the view's number key: never under a dialog.
        if let Some(view) = pick
            && self.engine.app.modal.is_none()
        {
            self.engine.app.view = view;
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("? keys · q quit").color(theme::FAINT).small());
            ui.label(
                RichText::new(self.engine.socket.display().to_string())
                    .color(theme::FAINT)
                    .small(),
            );
        });
    }

    fn focus_bar(&self, ui: &mut egui::Ui) {
        let labels = self.engine.app.focused_labels();
        ui.horizontal(|ui| {
            theme::section(ui, "FOCUS");
            for l in &labels {
                theme::pill(ui, l, theme::CYAN);
            }
            ui.label(RichText::new("F to change").color(theme::FAINT).small());
        });
    }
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
        if self.engine.app.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(next);

        egui::Panel::top("top")
            .exact_size(40.0)
            .frame(frame(theme::PANEL, 14, 0).stroke(Stroke::new(1.0, theme::BORDER)))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::left("views")
            .exact_size(176.0)
            .frame(frame(theme::PANEL, 8, 8))
            .show(ui, |ui| self.sidebar(ui));
        let focused = self.engine.app.is_focused();
        if focused {
            egui::Panel::top("focus")
                .frame(frame(theme::BG, 14, 6))
                .show(ui, |ui| self.focus_bar(ui));
        }
        egui::CentralPanel::default()
            .frame(frame(theme::BG, 12, 8))
            .show(ui, |ui| {
                // The TUI's own tab row (and focus bar) are drawn natively above.
                let skip = 1 + u16::from(focused);
                self.canvas.show(ui, &mut self.engine, skip);
            });
    }
}
