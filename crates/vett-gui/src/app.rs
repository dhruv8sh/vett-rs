//! The window: an activity bar and a sidebar of views, the current view drawn by the TUI app
//! on a canvas (keys, clicks and the wheel passed through), a command palette and toasts.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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

#[allow(clippy::struct_excessive_bools)] // independent UI toggles
pub struct App {
    pub(crate) engine: Engine,
    dock: Dock,
    focus: Focus,
    canvas: Canvas,
    sidebar: bool,
    /// The scripted tour (`VETT_GUI_DEMO=1`), and the rail held open by it.
    demo: Option<crate::demo::Demo>,
    demo_nav: bool,
    /// Show the TUI's own drawing instead of the native views.
    classic: bool,
    /// The Terminal page (all sessions, as tabs) is shown instead of a view.
    terminal_page: bool,
    /// Saved bug reports, counted when the app starts and after each save (never per frame).
    bug_count: Option<(usize, Option<std::path::PathBuf>)>,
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
            sidebar: false,
            demo: crate::demo::Demo::from_env(),
            demo_nav: false,
            classic: false,
            terminal_page: false,
            bug_count: None,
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
                    self.engine.app.select_builtin_view(v);
                    self.terminal_page = false;
                }
            }
            Action::Tab(i) => {
                if self.engine.app.modal.is_none() {
                    self.engine.select_tab_index(i);
                    self.terminal_page = false;
                }
            }
            Action::Key(k) => self.engine.send(Msg::Key(k)),
            Action::ToggleSidebar => self.sidebar = !self.sidebar,
            Action::ToggleTerminal => self.toggle_terminal(),
            Action::NewShell => self.new_shell(),
            Action::BugReports => {
                if self.engine.app.modal.is_none() {
                    let fx = vett_tui::captures::open_browser(&mut self.engine.app);
                    for e in fx {
                        self.engine.effect(e);
                    }
                    self.engine.dirty = true;
                    self.terminal_page = false;
                }
            }
            Action::Workflows => {
                if self.engine.app.modal.is_none() {
                    use vett_tui::workflows::{WorkflowAction, perform};
                    let fx = perform(&mut self.engine.app, WorkflowAction::OpenManager);
                    for e in fx {
                        self.engine.effect(e);
                    }
                    self.engine.dirty = true;
                    self.terminal_page = false;
                }
            }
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
            .rect_filled(outer, CornerRadius::same(theme::R_CARD), theme::dark::BG0);
        ui.painter().rect_stroke(
            outer,
            CornerRadius::same(theme::R_CARD),
            Stroke::new(
                1.0,
                if focused {
                    theme::dark::ACCENT.gamma_multiply(0.6)
                } else {
                    theme::dark::LINE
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
            ViewId::Graph => d.issue_graph.as_ref().map(|g| g.ready.len()),
            ViewId::Dashboard | ViewId::Settings => None,
        }
    }

    /// The navigation bar: icons, and at `t` > 0 (expanded) their labels, counts and the
    /// daemon's version. Each row is one hit target, icon and label on one line.
    fn nav(&mut self, ui: &mut egui::Ui, t: f32) {
        self.nav_logo(ui, t);
        ui.add_space(4.0);
        let mut pick: Option<NavPick> = None;
        let mut term = false;
        let room = (ui.available_height() - 2.0 * NAV_ROW - 12.0).max(NAV_ROW);
        egui::ScrollArea::vertical()
            .id_salt("nav-rows")
            .max_height(room)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                pick = self.nav_tab_rows(ui, t);
                ui.add_space(6.0);
                let n = self.dock.sessions.len();
                let term_tip = if n > 0 {
                    format!("Terminal ({n})")
                } else {
                    "Terminal".to_string()
                };
                term = nav_row(
                    ui,
                    "\u{EAE8}",
                    "Terminal",
                    (n > 0).then_some(n),
                    self.terminal_page,
                    t,
                    &term_tip,
                );
            });
        let below = ui.available_height() - 2.0 * NAV_ROW - 6.0;
        ui.add_space(below.max(0.0));
        let palette = nav_row(
            ui,
            "\u{E1C4}",
            "Commands",
            None,
            false,
            t,
            "Command palette  ·  Ctrl+Shift+P",
        );
        let pin_icon = if self.sidebar { "\u{E3E4}" } else { "\u{E3E2}" };
        let pin = nav_row(
            ui,
            pin_icon,
            if self.sidebar {
                "Collapse"
            } else {
                "Keep open"
            },
            None,
            false,
            t,
            "Toggle sidebar  ·  Ctrl+B",
        );
        match pick {
            Some(NavPick::Go(i)) => self.run(Action::Tab(i)),
            Some(NavPick::Edit(i)) => self.tab_key(i, 'E'),
            Some(NavPick::Delete(i)) => self.tab_key(i, 'X'),
            Some(NavPick::CopyLink(i)) => self.copy_tab_link(ui.ctx(), i),
            None => {}
        }
        if term {
            self.open_terminal_page();
        }
        if palette {
            self.palette = Palette {
                open: true,
                ..Palette::default()
            };
        }
        if pin {
            self.sidebar = !self.sidebar;
        }
    }

    fn nav_logo(&self, ui: &mut egui::Ui, t: f32) {
        let label_color = |c: Color32| c.gamma_multiply(t);
        ui.add_space(6.0);
        let (logo, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
        let p = ui.painter();
        p.text(
            logo.left_center() + vec2(NAV_ICON_X, 0.0),
            Align2::CENTER_CENTER,
            "▲",
            egui::FontId::proportional(18.0),
            theme::RAIL_TEXT,
        );
        if t > 0.0 {
            p.text(
                logo.left_center() + vec2(NAV_LABEL_X, 0.0),
                Align2::LEFT_CENTER,
                "vett",
                egui::FontId::new(15.0, theme::bold()),
                label_color(theme::RAIL_TEXT),
            );
            if let Some(s) = &self.engine.app.data.status {
                p.text(
                    logo.left_center() + vec2(NAV_LABEL_X + 38.0, 1.0),
                    Align2::LEFT_CENTER,
                    &s.version,
                    egui::FontId::monospace(10.5),
                    label_color(theme::RAIL_TEXT2),
                );
            }
        }
    }

    /// Selects tab `i`, then presses `c` (`E` edit, `X` delete: both act on the active tab).
    fn tab_key(&mut self, i: usize, c: char) {
        self.run(Action::Tab(i));
        self.run(Action::Key(KeyEvent::new(
            KeyCode::Char(c),
            KeyModifiers::NONE,
        )));
    }

    fn copy_tab_link(&mut self, ctx: &egui::Context, i: usize) {
        let Some(tab) = self.engine.app.tabs().into_iter().nth(i) else {
            return;
        };
        let link = vett_api::flow::DeepLink::Tab { id: tab.id }.to_uri();
        ctx.copy_text(link);
        self.toasts.push(Toast {
            text: "Copied tab link".into(),
            error: false,
            at: Instant::now(),
        });
    }

    /// Rows of the rail's tabs. Custom tabs wear their base view's glyph in the custom accent
    /// with a dot, show their own match count, and have a right-click menu.
    fn nav_tab_rows(&self, ui: &mut egui::Ui, t: f32) -> Option<NavPick> {
        let mut pick = None;
        let tabs = self.engine.app.tabs();
        let active_idx = self.engine.app.active_tab_index();
        for (i, tab) in tabs.iter().enumerate() {
            let on = i == active_idx && !self.terminal_page;
            let custom = tab.is_custom();
            // Shown as labels when open and as badges when collapsed.
            let cnt = if let Some(spec) = &tab.custom {
                vett_tui::tabs::tab_match_count(&self.engine.app, spec)
            } else {
                self.count(tab.base_view)
            };
            let title = match cnt {
                Some(n) => format!("{} ({n})", tab.title),
                None => tab.title.clone(),
            };
            let tip = if custom {
                format!(
                    "{title} \u{b7} custom {} \u{b7} E edit \u{b7} right-click for more",
                    tab.base_view.title()
                )
            } else {
                format!("{title}  \u{b7}  {}", i + 1)
            };
            let resp = nav_row_ex(
                ui,
                icon(tab.base_view),
                &tab.title,
                cnt,
                on,
                t,
                &tip,
                custom,
            );
            if resp.clicked() {
                pick = Some(NavPick::Go(i));
            }
            if custom {
                resp.context_menu(|ui| {
                    if ui.button("Edit tab\u{2026}    E").clicked() {
                        pick = Some(NavPick::Edit(i));
                        ui.close();
                    }
                    if ui.button("Delete tab\u{2026}    X").clicked() {
                        pick = Some(NavPick::Delete(i));
                        ui.close();
                    }
                    if ui.button("Copy link").clicked() {
                        pick = Some(NavPick::CopyLink(i));
                        ui.close();
                    }
                });
            }
        }
        pick
    }

    /// The navigation bar: collapsed by default with icon badges + hover tooltips, and toggled
    /// open/closed via the button or Ctrl+B (no hover-expand).
    fn nav_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let open = self.sidebar || self.demo_nav;
        let t = ctx.animate_bool_with_time(egui::Id::unique("nav-open"), open, 0.12);
        let w = NAV_SHUT + (NAV_OPEN - NAV_SHUT) * t;
        egui::Panel::left("nav")
            .exact_size(NAV_GAP * 2.0 + w)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG0)
                    .inner_margin(Margin::same(NAV_GAP_I8)),
            )
            .show(ui, |ui| {
                rail_frame(t).show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.shrink_clip_rect(ui.max_rect());
                    self.nav(ui, t);
                });
            });
    }

    // ---- the scripted tour's moves (see `demo.rs`) ----

    fn demo_frame(&mut self, ctx: &egui::Context) {
        if let Some(mut demo) = self.demo.take() {
            let now = ctx.input(|i| i.time);
            if crate::demo::tick(self, &mut demo, now) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            self.demo = Some(demo);
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub fn demo_view(&mut self, v: ViewId) {
        self.classic = false;
        self.run(Action::View(v));
    }

    pub fn demo_nav(&mut self, open: bool) {
        self.demo_nav = open;
    }

    pub fn demo_query(&mut self, list: &'static str, text: &str) {
        self.engine.app.host_queries.insert(list, text.to_string());
    }

    pub fn demo_terminal(&mut self) {
        self.open_terminal_page();
    }

    pub fn demo_type(&mut self, text: &str) {
        if let Some(s) = self.dock.sessions.get_mut(self.dock.active) {
            s.write(text.as_bytes());
        }
    }

    pub fn demo_palette(&mut self, open: bool) {
        self.palette = Palette {
            open,
            ..Palette::default()
        };
        if open {
            self.palette.query = "rev".into();
        }
    }

    pub fn demo_classic(&mut self, on: bool) {
        self.classic = on;
    }

    /// The Terminal page: every session as a tab, a new shell when there is none.
    fn open_terminal_page(&mut self) {
        self.terminal_page = true;
        if self.dock.sessions.is_empty() {
            self.run(Action::NewShell);
        }
        self.focus = Focus::Term;
    }

    /// The number of saved bug reports, re-read only when a new one was saved.
    fn bug_report_count(&mut self) -> usize {
        let saved = self.engine.app.last_capture.clone();
        if self
            .bug_count
            .as_ref()
            .is_none_or(|(_, seen)| *seen != saved)
        {
            let dir = vett_tui::capture::captures_dir_or_default(&self.engine.app);
            let n = vett_client::trace::list_captures(&dir).len();
            self.bug_count = Some((n, saved));
        }
        self.bug_count.as_ref().map_or(0, |(n, _)| *n)
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let mut open_palette = false;
        let mut open_bugs = false;
        let bugs = self.bug_report_count();
        let mut edit_tab = false;
        let totals = self
            .engine
            .app
            .active_tab_spec()
            .and_then(|spec| self.count(spec_view(spec)));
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
            let custom = (!self.terminal_page)
                .then(|| app.active_tab_spec().cloned())
                .flatten();
            match &custom {
                Some(spec) => {
                    edit_tab = custom_tab_title(ui, spec, app, totals);
                }
                None => {
                    ui.label(theme::strong(title).size(15.0));
                }
            }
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
                ui.add_space(6.0);
                open_bugs = bug_reports_button(ui, bugs);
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
        if edit_tab {
            self.run(Action::Key(KeyEvent::new(
                KeyCode::Char('E'),
                KeyModifiers::NONE,
            )));
        }
        if open_bugs {
            self.run(Action::BugReports);
        }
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
        let items = palette::items(Some(&self.engine.app));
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
                                &item.hint,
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

/// Header of an active custom tab: `title (shown/total)`, a `custom · <base>` pill and the
/// Edit button. Returns whether Edit was clicked.
fn custom_tab_title(
    ui: &mut egui::Ui,
    spec: &vett_api::flow::TabSpec,
    app: &vett_tui::app::App,
    total: Option<usize>,
) -> bool {
    let text = match (vett_tui::tabs::tab_match_count(app, spec), total) {
        (Some(s), Some(t)) => format!("{} ({s}/{t})", spec.title),
        (Some(s), None) => format!("{} ({s})", spec.title),
        _ => spec.title.clone(),
    };
    ui.label(theme::strong(&text).size(15.0));
    ui.add_space(6.0);
    theme::pill(
        ui,
        &format!("custom \u{b7} {}", app.view.title()),
        theme::VIOLET,
    );
    ui.add_space(4.0);
    ui.add(
        egui::Button::new(
            RichText::new("\u{270E} Edit tab  E")
                .color(theme::VIOLET)
                .small(),
        )
        .fill(theme::BG2)
        .stroke(Stroke::new(1.0, theme::LINE)),
    )
    .on_hover_text("Edit this custom tab (E); delete with X")
    .clicked()
}

fn spec_view(spec: &vett_api::flow::TabSpec) -> ViewId {
    vett_tui::tabs::to_view(spec.base_view)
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
        ViewId::Graph => egui_phosphor::regular::GRAPH,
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
        self.demo_frame(&ctx);
        self.keys(&ctx);
        let next = self.engine.pump();
        self.collect_toast();
        self.collect_sessions(&ctx);
        if self.engine.app.quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(next);

        self.nav_panel(ui, &ctx);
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
            .frame(
                egui::Frame::new()
                    .fill(theme::BG1)
                    .stroke(Stroke::new(1.0, theme::LINE))
                    .corner_radius(CornerRadius::same(theme::R_CARD + 6))
                    .outer_margin(Margin {
                        left: 4,
                        right: 12,
                        top: 0,
                        bottom: 12,
                    })
                    .inner_margin(Margin::symmetric(18, 14))
                    .shadow(egui::Shadow {
                        offset: [0, 6],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(110),
                    }),
            )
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

const NAV_SHUT: f32 = 56.0;
/// Space around the rail.
const NAV_GAP: f32 = 10.0;
const NAV_GAP_I8: i8 = 10;
const NAV_ROW: f32 = 32.0;
const NAV_OPEN: f32 = 216.0;
const NAV_ICON_X: f32 = 28.0;
const NAV_LABEL_X: f32 = 50.0;

/// What a click in the rail's tab rows asks for.
enum NavPick {
    Go(usize),
    Edit(usize),
    Delete(usize),
    CopyLink(usize),
}

/// One navigation row: icon, label (faded in by `t`) and count on one 36 px line.
fn nav_row(
    ui: &mut egui::Ui,
    glyph: &str,
    title: &str,
    count: Option<usize>,
    on: bool,
    t: f32,
    tip: &str,
) -> bool {
    nav_row_ex(ui, glyph, title, count, on, t, tip, false).clicked()
}

/// [`nav_row`] returning its response; a `custom` row tints its glyph violet and pins a dot
/// to the glyph's top-right corner.
#[allow(clippy::too_many_arguments)] // one paint routine; every argument is a distinct input
fn nav_row_ex(
    ui: &mut egui::Ui,
    glyph: &str,
    title: &str,
    count: Option<usize>,
    on: bool,
    t: f32,
    tip: &str,
    custom: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), NAV_ROW), Sense::click());
    let painter = ui.painter();
    let backdrop = rect.shrink2(vec2(7.0, 2.0));
    if on {
        painter.rect_filled(
            backdrop,
            CornerRadius::same(theme::R_WIDGET),
            theme::RAIL_HI,
        );
    } else if resp.hovered() {
        painter.rect_filled(
            backdrop,
            CornerRadius::same(theme::R_WIDGET),
            theme::RAIL_HI.gamma_multiply(0.55),
        );
    }
    let lit = on || resp.hovered();
    let fg = match (custom, lit) {
        (true, true) => theme::VIOLET,
        (true, false) => theme::VIOLET.gamma_multiply(0.75),
        (false, true) => theme::RAIL_TEXT,
        (false, false) => theme::RAIL_TEXT2,
    };
    let mid = rect.left_center();
    painter.text(
        mid + vec2(NAV_ICON_X, 0.0),
        Align2::CENTER_CENTER,
        glyph,
        egui::FontId::proportional(18.0),
        fg,
    );
    if custom {
        // Bottom-right: the count badge owns the top-right corner when the bar is collapsed.
        let at = mid + vec2(NAV_ICON_X + 10.0, 9.0);
        painter.circle_filled(at, 4.0, theme::RAIL);
        painter.circle_filled(at, 2.5, theme::VIOLET);
    }
    if t < 0.9
        && let Some(n) = count
        && n > 0
    {
        draw_nav_badge(painter, mid, n, on, 1.0 - t);
    }
    if t > 0.0 {
        let text = if on {
            theme::RAIL_TEXT
        } else {
            theme::RAIL_TEXT2
        };
        let font = if on {
            egui::FontId::new(13.0, theme::bold())
        } else {
            theme::ui_font(13.0)
        };
        painter.text(
            mid + vec2(NAV_LABEL_X, 0.0),
            Align2::LEFT_CENTER,
            title,
            font,
            text.gamma_multiply(t),
        );
        if let Some(n) = count {
            painter.text(
                rect.right_center() - vec2(14.0, 0.0),
                Align2::RIGHT_CENTER,
                n.to_string(),
                egui::FontId::monospace(11.0),
                (if on {
                    theme::RAIL_TEXT
                } else {
                    theme::RAIL_TEXT2
                })
                .gamma_multiply(t),
            );
        }
    }
    if t < 0.5 {
        resp.on_hover_text(tip)
    } else {
        resp
    }
}

/// Draws a corner count pill on a collapsed navigation icon.
fn draw_nav_badge(painter: &egui::Painter, mid: egui::Pos2, n: usize, on: bool, alpha: f32) {
    let text = badge_label(n);
    let font = egui::FontId::new(9.5, theme::bold());
    let text_color = if on {
        theme::ON_ACCENT
    } else {
        theme::RAIL_TEXT
    }
    .gamma_multiply(alpha);
    let galley = painter.layout_no_wrap(text, font, text_color);
    let badge_w = (galley.size().x + 7.0).max(15.0);
    let badge_h = 14.0;
    let center = mid + vec2(NAV_ICON_X + 10.0, -7.0);
    let badge_rect = egui::Rect::from_center_size(center, vec2(badge_w, badge_h));
    let fill = if on { theme::ACCENT } else { theme::BG3 }.gamma_multiply(alpha);
    painter.rect_filled(badge_rect, CornerRadius::same(7), fill);
    painter.rect_stroke(
        badge_rect,
        CornerRadius::same(7),
        Stroke::new(1.5, theme::RAIL.gamma_multiply(alpha)),
        egui::StrokeKind::Outside,
    );
    painter.galley(
        badge_rect.center() - galley.size() * 0.5,
        galley,
        text_color,
    );
}

fn badge_label(n: usize) -> String {
    if n > 99 {
        "99+".to_string()
    } else {
        n.to_string()
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=255
fn f32_alpha(a: f32) -> u8 {
    a.clamp(0.0, 255.0) as u8
}

/// The dark, rounded navigation rail; `t` (how far it is open) deepens its shadow.
fn rail_frame(t: f32) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::RAIL)
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::symmetric(0, 6))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(f32_alpha(70.0 + 60.0 * t)),
        })
}

/// The header's "Bug reports (N)" button; true when clicked.
fn bug_reports_button(ui: &mut egui::Ui, count: usize) -> bool {
    ui.add(
        egui::Button::new(
            RichText::new(format!("Bug reports ({count})"))
                .color(theme::TEXT3)
                .small(),
        )
        .fill(theme::BG2)
        .stroke(Stroke::new(1.0, theme::LINE)),
    )
    .on_hover_text("Browse saved bug reports (Z) · ! captures a new one")
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::badge_label;

    #[test]
    fn badge_label_caps_at_99_plus() {
        assert_eq!(badge_label(1), "1");
        assert_eq!(badge_label(23), "23");
        assert_eq!(badge_label(99), "99");
        assert_eq!(badge_label(100), "99+");
    }
}
