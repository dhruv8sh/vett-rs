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
use crate::dialogs;
use crate::engine::Engine;
use crate::input;
use crate::palette::{self, Action};
use crate::term::Session;
use crate::theme;
use crate::views;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    App,
    Term,
}

/// The terminal dock: sessions launched from the app, and shells.
#[derive(Default)]
struct Dock {
    sessions: Vec<Session>,
    active: usize,
    open: bool,
    maximized: bool,
    wheel: f32,
}

pub struct App {
    engine: Engine,
    dock: Dock,
    focus: Focus,
    canvas: Canvas,
    sidebar: bool,
    /// Show the TUI's own drawing instead of the native views.
    classic: bool,
    /// The Terminal page (all sessions, as tabs) is shown instead of a view.
    terminal_page: bool,
    palette: Palette,
    toasts: Vec<Toast>,
    /// When the app's last status message was set, so each shows as one toast.
    seen_status: Option<Instant>,
    wake: egui::Context,
}

impl App {
    pub fn new(engine: Engine, wake: egui::Context) -> Self {
        Self {
            engine,
            dock: Dock::default(),
            focus: Focus::App,
            canvas: Canvas::new(),
            sidebar: true,
            classic: false,
            terminal_page: false,
            palette: Palette::default(),
            toasts: Vec::new(),
            seen_status: None,
            wake,
        }
    }

    fn run(&mut self, action: Action) {
        match action {
            // Like the view's number key: never under a dialog.
            Action::View(v) => {
                if self.engine.app.modal.is_none() {
                    self.engine.app.view = v;
                    self.terminal_page = false;
                }
            }
            Action::Key(k) => self.engine.send(Msg::Key(k)),
            Action::ToggleSidebar => self.sidebar = !self.sidebar,
            Action::ToggleTerminal => self.toggle_terminal(),
            Action::NewShell => self.new_shell(),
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
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Backtick)) {
            self.toggle_terminal();
        }
        if self.focus == Focus::App && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B))
        {
            self.sidebar = !self.sidebar;
        }
        if self.palette.open {
            return;
        }
        if self.focus == Focus::Term && self.dock.open {
            if let Some(s) = self.dock.sessions.get_mut(self.dock.active) {
                for ev in ctx.input(|i| i.events.clone()) {
                    match ev {
                        egui::Event::Text(t) => s.write(t.as_bytes()),
                        egui::Event::Paste(t) => s.paste(&t),
                        // Ctrl+Shift+C copies; Ctrl+C copies a selection, else interrupts.
                        egui::Event::Key {
                            key: Key::C,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.command && modifiers.shift => {
                            if let Some(t) = s.selected_text() {
                                ctx.copy_text(t);
                            }
                        }
                        egui::Event::Copy => match s.selected_text() {
                            Some(t) => {
                                ctx.copy_text(t);
                                s.clear_selection();
                            }
                            None => s.write(&[3]),
                        },
                        egui::Event::Cut => s.write(&[0x18]),
                        egui::Event::Key {
                            key: Key::V,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.command && modifiers.shift => {
                            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                        }
                        egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => s.key(key, modifiers),
                        _ => {}
                    }
                }
            }
            return;
        }
        if ctx.egui_wants_keyboard_input() || self.native_dialogs() {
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

    /// The TUI's dialogs as native forms (the classic view draws them itself).
    fn modal(&mut self, ctx: &egui::Context) {
        if self.native_dialogs() {
            dialogs::show(ctx, &mut self.engine);
        }
    }

    fn native_dialogs(&self) -> bool {
        self.engine.app.modal.is_some() && !self.classic && views::native(self.engine.app.view)
    }

    fn toggle_terminal(&mut self) {
        if self.dock.open && self.focus == Focus::Term {
            self.dock.open = false;
            self.focus = Focus::App;
        } else {
            self.dock.open = true;
            if self.dock.sessions.is_empty() {
                self.new_shell();
            }
            self.focus = Focus::Term;
        }
    }

    fn new_shell(&mut self) {
        let shell = std::env::var_os("SHELL")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".into());
        let cwd = std::env::var_os("HOME").map_or_else(|| "/".into(), std::path::PathBuf::from);
        self.open_session(&vett_tui::Embedded {
            title: "shell".into(),
            cwd,
            argv: vec![shell],
        });
    }

    fn open_session(&mut self, e: &vett_tui::Embedded) {
        match Session::spawn(e, (24, 100), self.wake.clone()) {
            Ok(s) => {
                self.dock.sessions.push(s);
                self.dock.active = self.dock.sessions.len() - 1;
                self.dock.open = true;
                self.focus = Focus::Term;
            }
            Err(err) => self.toasts.push(Toast {
                text: format!("cannot open a terminal: {err:#}"),
                error: true,
                at: Instant::now(),
            }),
        }
    }

    /// Opens sessions the app launched, and handles what running ones asked for: clipboard
    /// copies, bells, titles, exits. The tab in view is marked seen.
    fn collect_sessions(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.engine.sessions.try_recv() {
            self.open_session(&e);
        }
        let shown = self.dock.open.then_some(self.dock.active);
        for (i, s) in self.dock.sessions.iter_mut().enumerate() {
            let (_bell, _title, copy) = s.poll();
            if let Some(text) = copy {
                ctx.copy_text(text);
                self.toasts.push(Toast {
                    text: format!("{} copied to the clipboard", s.title),
                    error: false,
                    at: Instant::now(),
                });
            }
            if s.exited() && !s.reported_exit {
                s.reported_exit = true;
                self.toasts.push(Toast {
                    text: format!("{} exited", s.title),
                    error: false,
                    at: Instant::now(),
                });
            }
            if shown == Some(i) {
                s.activity = false;
                s.bell = false;
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one strip of widgets; split when the dock moves to its own module
    fn dock_tabs(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        let mut pick = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            theme::section(ui, "TERMINAL");
            ui.add_space(8.0);
            for (i, s) in self.dock.sessions.iter().enumerate() {
                let on = i == self.dock.active;
                let fill = if on { theme::BG2 } else { Color32::TRANSPARENT };
                let resp = egui::Frame::new()
                    .fill(fill)
                    .stroke(Stroke::new(
                        1.0,
                        if on {
                            theme::LINE
                        } else {
                            Color32::TRANSPARENT
                        },
                    ))
                    .corner_radius(CornerRadius::same(theme::R_WIDGET))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let c = if s.exited() {
                                theme::TEXT3
                            } else if s.bell {
                                theme::YELLOW
                            } else if s.activity && !on {
                                theme::ACCENT
                            } else {
                                theme::GREEN
                            };
                            let (r, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 3.0, c);
                            ui.label(
                                RichText::new(&s.title)
                                    .color(if on { theme::TEXT } else { theme::TEXT2 })
                                    .small(),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("\u{E4F6}").color(theme::TEXT3),
                                    )
                                    .frame(false)
                                    .small(),
                                )
                                .clicked()
                            {
                                close = Some(i);
                            }
                        });
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_text(&s.cwd);
                if resp.clicked() {
                    pick = Some(i);
                }
            }
            let tool = |ui: &mut egui::Ui, t: &str, tip: &str| {
                ui.add(egui::Button::new(RichText::new(t).color(theme::TEXT2)).frame(false))
                    .on_hover_text(tip)
                    .clicked()
            };
            if tool(ui, "\u{E3D4}", "New shell") {
                self.new_shell();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tool(ui, "\u{E136}", "Hide  ·  Ctrl+`") {
                    self.dock.open = false;
                    self.focus = Focus::App;
                }
                let max = if self.dock.maximized {
                    "\u{E1CE}"
                } else {
                    "\u{E1D0}"
                };
                if tool(ui, max, "Maximise") {
                    self.dock.maximized = !self.dock.maximized;
                }
                if let Some(s) = self.dock.sessions.get(self.dock.active)
                    && tool(
                        ui,
                        "\u{E1CA}",
                        "Copy the selection, or the screen  ·  Ctrl+Shift+C",
                    )
                {
                    ui.ctx()
                        .copy_text(s.selected_text().unwrap_or_else(|| s.text()));
                }
            });
        });
        if let Some(i) = pick {
            self.dock.active = i;
            self.focus = Focus::Term;
        }
        if let Some(i) = close {
            self.dock.sessions.remove(i);
            self.dock.active = self
                .dock
                .active
                .min(self.dock.sessions.len().saturating_sub(1));
            if self.dock.sessions.is_empty() {
                self.dock.open = false;
                self.dock.maximized = false;
                self.focus = Focus::App;
            }
        }
    }

    #[allow(clippy::too_many_lines)] // pointer handling and painting of one screen
    fn dock_body(&mut self, ui: &mut egui::Ui) {
        let font = egui::FontId::monospace(crate::canvas::FONT_SIZE);
        let bold = egui::FontId::new(crate::canvas::FONT_SIZE, theme::mono_bold_family());
        let (cw, ch) = ui
            .ctx()
            .fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font) + 2.0));
        let (outer, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let focused = self.focus == Focus::Term;
        ui.painter()
            .rect_filled(outer, CornerRadius::same(theme::R_CARD), theme::BG0);
        ui.painter().rect_stroke(
            outer,
            CornerRadius::same(theme::R_CARD),
            Stroke::new(
                1.0,
                if focused {
                    theme::ACCENT.gamma_multiply(0.6)
                } else {
                    theme::LINE
                },
            ),
            egui::StrokeKind::Inside,
        );
        if resp.clicked() || resp.drag_started() {
            self.focus = Focus::Term;
        }
        let inner = outer.shrink(8.0);
        let Some(s) = self.dock.sessions.get_mut(self.dock.active) else {
            return;
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (cols, rows) = ((inner.width() / cw) as u16, (inner.height() / ch) as u16);
        s.resize(rows.max(2), cols.max(10));
        // The cell under the pointer, clamped to the screen so a drag past an edge still
        // selects to it.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cell = |p: egui::Pos2| -> crate::term::Pos {
            let c = ((p.x - inner.left()) / cw).clamp(0.0, f32::from(cols.max(1) - 1)) as u16;
            let r = ((p.y - inner.top()) / ch).clamp(0.0, f32::from(rows.max(1) - 1)) as u16;
            (r, c)
        };
        if let Some(p) = resp.interact_pointer_pos() {
            if resp.drag_started() {
                s.select_start(cell(ui.input(|i| i.pointer.press_origin()).unwrap_or(p)));
            } else if resp.dragged() {
                s.select_to(cell(p));
            }
        }
        let mut word = None;
        if resp.double_clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            word = Some(cell(p));
        } else if resp.clicked() {
            s.clear_selection();
            // Ctrl+click (Cmd on macOS) opens the link under the pointer.
            if ui.input(|i| i.modifiers.command)
                && let Some(p) = resp.interact_pointer_pos()
            {
                let (r, c) = cell(p);
                if let Some(url) = crate::term::link_at(&s.row_symbols(r), c) {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
        }
        if resp.secondary_clicked()
            && let Some(t) = s.selected_text()
        {
            ui.ctx().copy_text(t);
            self.toasts.push(Toast {
                text: "copied".into(),
                error: false,
                at: Instant::now(),
            });
        }
        if let Some(p) = resp.hover_pos() {
            let over_link = ui.input(|i| i.modifiers.command) && {
                let (r, c) = cell(p);
                crate::term::link_at(&s.row_symbols(r), c).is_some()
            };
            ui.ctx().set_cursor_icon(if over_link {
                egui::CursorIcon::PointingHand
            } else {
                egui::CursorIcon::Text
            });
        }
        if resp.hovered() {
            self.dock.wheel += ui.input(|i| i.smooth_scroll_delta.y);
            #[allow(clippy::cast_possible_truncation)]
            let lines = (self.dock.wheel / ch) as isize;
            if lines != 0 {
                s.scroll_by(lines);
                #[allow(clippy::cast_precision_loss)]
                let used = lines as f32 * ch;
                self.dock.wheel -= used;
            }
        }
        select_overlay(&ui.painter_at(inner), inner, (cw, ch), cols, s, word);
        let (prep, cursor) = s.prepared();
        let cursor = cursor.filter(|_| focused);
        crate::cells::paint(
            &ui.painter_at(inner),
            inner,
            (cw, ch),
            (&font, &bold),
            prep,
            cursor,
        );
        status_overlay(ui.painter(), inner, s);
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
            let on = view == current && !self.terminal_page;
            if nav_tile(
                ui,
                icon(view),
                on,
                &format!("{}  ·  {}", view.title(), i + 1),
            ) {
                pick = Some(view);
            }
        }
        let n = self.dock.sessions.len();
        let tip = format!("Terminal  ·  {n} sessions");
        if nav_tile(ui, "\u{EAE8}", self.terminal_page, &tip) {
            self.open_terminal_page();
        }
        if let Some(v) = pick {
            self.run(Action::View(v));
        }
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.add_space(8.0);
            let r = ui
                .add(
                    egui::Button::new(RichText::new("\u{E1C4}").size(15.0).color(theme::TEXT3))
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

    /// The Terminal page: every session as a tab, a new shell when there is none.
    fn open_terminal_page(&mut self) {
        self.terminal_page = true;
        if self.dock.sessions.is_empty() {
            self.run(Action::NewShell);
        }
        self.focus = Focus::Term;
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
            let on = view == current && !self.terminal_page;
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
        ui.add_space(8.0);
        theme::section(ui, "TOOLS");
        let n = self.dock.sessions.len();
        let term = sidebar_row(ui, "Terminal", self.terminal_page, (n > 0).then_some(n));
        daemon_stats(ui, app.data.status.as_ref());
        if let Some(v) = pick {
            self.run(Action::View(v));
        }
        if term {
            self.open_terminal_page();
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
            let title = if self.terminal_page {
                "Terminal"
            } else {
                app.view.title()
            };
            ui.label(theme::strong(title).size(15.0));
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
                if views::native(self.engine.app.view) {
                    ui.add_space(6.0);
                    let label = if self.classic {
                        "▦ Native view"
                    } else {
                        "▤ Classic view"
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(label).color(theme::TEXT3).small())
                                .frame(false),
                        )
                        .on_hover_text("Switch between native components and the TUI's own drawing")
                        .clicked()
                    {
                        self.classic = !self.classic;
                    }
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

/// Selects the word at `word` (a double click), then paints the selection under the text.
fn select_overlay(
    p: &egui::Painter,
    inner: egui::Rect,
    (cw, ch): (f32, f32),
    cols: u16,
    s: &mut Session,
    word: Option<crate::term::Pos>,
) {
    if let Some((r, c)) = word {
        let (a, b) = crate::term::word_at(&s.row_symbols(r), c);
        s.select_range((r, a), (r, b));
    }
    if let Some(sel) = s.selection() {
        // One highlight bar per selected row, under the text.
        for r in (sel.0).0..=(sel.1).0 {
            let from = if r == (sel.0).0 { (sel.0).1 } else { 0 };
            let to = if r == (sel.1).0 {
                (sel.1).1
            } else {
                cols.saturating_sub(1)
            };
            debug_assert!(crate::term::selected(sel, (r, from)));
            let top = inner.top() + f32::from(r) * ch;
            let bar = egui::Rect::from_min_max(
                egui::pos2(inner.left() + f32::from(from) * cw, top),
                egui::pos2(inner.left() + f32::from(to + 1) * cw, top + ch),
            );
            p.rect_filled(bar, 2.0, theme::ACCENT.gamma_multiply(0.30));
        }
    }
}

/// "process exited" and the scrollback position, over the screen.
fn status_overlay(p: &egui::Painter, inner: egui::Rect, s: &Session) {
    if s.exited() {
        p.text(
            inner.right_bottom() - vec2(4.0, 4.0),
            Align2::RIGHT_BOTTOM,
            "process exited",
            theme::ui_font(11.0),
            theme::TEXT3,
        );
    }
    if s.scroll > 0 {
        p.text(
            inner.right_top() + vec2(-4.0, 4.0),
            Align2::RIGHT_TOP,
            format!("↑ {} lines", s.scroll),
            theme::ui_font(11.0),
            theme::YELLOW,
        );
    }
}

fn icon(view: ViewId) -> &'static str {
    match view {
        ViewId::Dashboard => "\u{E464}",
        ViewId::Reviews => "\u{E16E}",
        ViewId::Prs => "\u{E282}",
        ViewId::Builds => "\u{E80E}",
        ViewId::Tasks => "\u{EADC}",
        ViewId::Milestones => "\u{E622}",
        ViewId::Worktrees => "\u{E278}",
        ViewId::Settings => "\u{E270}",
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
        self.collect_sessions(&ctx);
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
        let docked = self.dock.open && !self.dock.sessions.is_empty();
        if docked && !self.dock.maximized && !self.terminal_page {
            egui::Panel::bottom("terminal")
                .resizable(true)
                .default_size(320.0)
                .size_range(140.0..=900.0)
                .frame(frame(theme::BG1, 12, 8).stroke(Stroke::new(1.0, theme::LINE)))
                .show(ui, |ui| {
                    self.dock_tabs(ui);
                    ui.add_space(4.0);
                    self.dock_body(ui);
                });
        }
        egui::CentralPanel::default()
            .frame(frame(theme::BG0, 12, 4))
            .show(ui, |ui| {
                if self.terminal_page {
                    if self.dock.sessions.is_empty() {
                        crate::widgets::empty(
                            ui,
                            "\u{EAE8}",
                            "No terminal sessions",
                            "Launched agents and shells open here.",
                        );
                        ui.vertical_centered(|ui| {
                            if crate::widgets::button(
                                ui,
                                crate::widgets::Kind::Primary,
                                "\u{E3D4} New shell",
                            )
                            .clicked()
                            {
                                self.run(Action::NewShell);
                            }
                        });
                    } else {
                        self.dock_tabs(ui);
                        ui.add_space(4.0);
                        self.dock_body(ui);
                    }
                    return;
                }
                if docked && self.dock.maximized {
                    self.dock_tabs(ui);
                    ui.add_space(4.0);
                    self.dock_body(ui);
                    return;
                }
                let before = ui.input(|i| i.pointer.any_pressed());
                let hovered = ui.rect_contains_pointer(ui.max_rect());
                if self.classic || !views::native(self.engine.app.view) {
                    // The TUI's tab row and focus bar are drawn natively.
                    let skip = 1 + u16::from(self.engine.app.is_focused());
                    self.canvas.show(ui, &mut self.engine, skip);
                } else {
                    views::show(ui, &mut self.engine);
                }
                if before && hovered {
                    self.focus = Focus::App;
                }
            });
        self.modal(&ctx);
        self.palette(&ctx);
        self.toasts(&ctx);
    }
}

/// One activity-bar button: an icon tile with the accent bar when `on`.
fn nav_tile(ui: &mut egui::Ui, glyph: &str, on: bool, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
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
    let color = if on {
        theme::ACCENT
    } else if resp.hovered() {
        theme::TEXT2
    } else {
        theme::TEXT3
    };
    p.text(
        tile.center(),
        Align2::CENTER_CENTER,
        glyph,
        egui::FontId::proportional(17.0),
        color,
    );
    resp.on_hover_text(tip).clicked()
}

/// One sidebar row: a title and an optional count.
fn sidebar_row(ui: &mut egui::Ui, title: &str, on: bool, count: Option<usize>) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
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
    let font = if on {
        egui::FontId::new(13.0, theme::bold())
    } else {
        theme::ui_font(13.0)
    };
    p.text(
        rect.left_center() + vec2(10.0, 0.0),
        Align2::LEFT_CENTER,
        title,
        font,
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
    resp.clicked()
}
