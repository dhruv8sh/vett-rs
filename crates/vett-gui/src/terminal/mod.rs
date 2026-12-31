//! The terminal of the window: shells and agent sessions in tabs, at the bottom or over the
//! whole page. While it has the keyboard every key goes to its program, but for `ctrl+backtick`,
//! which shows and hides it.
//!
//! A shell belongs to the window. An agent runs in the daemon: its tab shows it, whoever
//! launched it, and it goes on when the window closes.

mod agents;
mod keys;
mod pty;
mod screen;

use std::path::PathBuf;

use eframe::egui::{
    self, Align, CursorIcon, Event, EventFilter, Id, Key, Layout, Modifiers, PointerButton, Rect,
    Response, RichText, Sense, Ui, ViewportCommand, vec2,
};
use vett_launch::Embedded;
use vett_session::{Attachment, Client};
use vett_view::Embedding;

use crate::components as c;
use crate::icons::Icon;
use crate::theme;
use agents::Agents;
use pty::{Pos, Session};
use screen::Metrics;

/// The key that shows and hides it, as help names it.
pub const KEY: &str = "ctrl+`";
const FONT_SIZE: f32 = 13.0;
const PADDING: f32 = 8.0;

/// What a yes to the question closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closing {
    Tab(usize),
    Window,
}

/// What the person is told about a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Did(String),
    Failed(String),
}

#[derive(Default)]
pub struct Dock {
    open: bool,
    maximized: bool,
    sessions: Vec<Session>,
    active: usize,
    closing: Option<Closing>,
    /// The wheel's turn not yet a whole line.
    wheel: f32,
    notes: Vec<Note>,
    /// Where to open the shell asked for: which one is a setting, which the session reads.
    wants: Option<PathBuf>,
    agents: Option<Agents>,
    /// The agent to show as soon as its tab is there.
    awaited: Option<String>,
}

fn id() -> Id {
    Id::unique("terminal")
}

impl Dock {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether it is drawn over the whole page.
    pub fn fills(&self) -> bool {
        self.open && self.maximized
    }

    #[cfg(test)]
    pub fn has_tabs(&self) -> bool {
        !self.sessions.is_empty()
    }

    /// A session out of sight has something new.
    pub fn calls(&self) -> bool {
        let unseen = |s: &Session| s.bell || s.activity;
        !self.open && self.sessions.iter().any(unseen)
    }

    /// Whether it waits for an answer.
    pub fn asks(&self) -> bool {
        self.closing.is_some()
    }

    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    pub fn take_wanted_shell(&mut self) -> Option<PathBuf> {
        self.wants.take()
    }

    fn focus(ctx: &egui::Context) {
        ctx.memory_mut(|m| m.request_focus(id()));
    }

    /// Shows the agents running in the daemon, now and as they come.
    pub fn follow_agents(&mut self, ctx: &egui::Context, client: Client) {
        match Agents::follow(client, ctx.clone()) {
            Ok(agents) => self.agents = Some(agents),
            Err(e) => {
                let note = Note::Failed(format!("cannot follow the running agents: {e}"));
                self.notes.push(note);
            }
        }
    }

    /// Opens a shell in a new tab, or goes to an agent's, with the keyboard on it.
    pub fn open(&mut self, ctx: &egui::Context, e: Embedding) {
        match e {
            Embedding::Shell(e) => self.start(ctx, e),
            Embedding::Agent(session) => {
                self.awaited = Some(session.id);
                self.show_awaited(ctx);
            }
        }
    }

    /// Goes to the daemon's agent session `id`, as soon as it has its tab.
    pub fn show_agent(&mut self, ctx: &egui::Context, id: String) {
        self.awaited = Some(id);
        self.show_awaited(ctx);
        if self.awaited.is_some() {
            let text = "Waiting for the agent's session to show in the terminal";
            self.notes.push(Note::Did(text.to_owned()));
        }
    }

    fn start(&mut self, ctx: &egui::Context, e: Embedded) {
        let title = e.title.clone();
        match Session::spawn(e, (24, 80), ctx.clone()) {
            Ok(s) => {
                self.sessions.push(s);
                self.go_to(ctx, self.sessions.len() - 1);
            }
            Err(why) => {
                let note = Note::Failed(format!("cannot open {title} in the terminal: {why}"));
                self.notes.push(note);
            }
        }
    }

    fn go_to(&mut self, ctx: &egui::Context, tab: usize) {
        self.active = tab;
        self.open = true;
        Self::focus(ctx);
    }

    fn show_awaited(&mut self, ctx: &egui::Context) {
        let Some(id) = &self.awaited else { return };
        let is = |s: &Session| s.agent() == Some(id);
        if let Some(tab) = self.sessions.iter().position(is) {
            self.awaited = None;
            self.go_to(ctx, tab);
        }
    }

    /// Gives a new agent its tab, which does not take the place of the one shown.
    fn appeared(&mut self, ctx: &egui::Context, a: Attachment) {
        let title = a.session.title.clone();
        match Session::attached(a, ctx.clone()) {
            Ok(s) => self.sessions.push(s),
            Err(why) => {
                let note = Note::Failed(format!("cannot show the agent of {title}: {why}"));
                self.notes.push(note);
            }
        }
    }

    /// Asks for a shell where the shown session is, else at home.
    fn want_shell(&mut self) {
        let here = self.sessions.get(self.active).map(|s| s.of.cwd.clone());
        let home = || std::env::var_os("HOME").map(PathBuf::from);
        let cwd = here.filter(|d| d.is_dir()).or_else(home);
        self.wants = Some(cwd.unwrap_or_else(|| "/".into()));
    }

    /// Shows it with the keyboard on it; hides it when it has that already.
    pub fn toggle(&mut self, ctx: &egui::Context) {
        if self.open && ctx.memory(|m| m.has_focus(id())) {
            self.hide(ctx);
            return;
        }
        if self.sessions.is_empty() {
            self.want_shell();
            return;
        }
        self.open = true;
        Self::focus(ctx);
    }

    /// Shows or hides it by the mouse, whose press took the keyboard from it.
    pub fn show_or_hide(&mut self, ctx: &egui::Context) {
        if self.open {
            self.hide(ctx);
        } else {
            self.toggle(ctx);
        }
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.open = false;
        ctx.memory_mut(|m| m.surrender_focus(id()));
    }

    /// The key that shows it, and every key while it has the keyboard.
    pub fn keys(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Backtick)) {
            self.toggle(ctx);
            return;
        }
        if !self.open || !ctx.memory(|m| m.has_focus(id())) {
            return;
        }
        let Some(s) = self.sessions.get_mut(self.active) else {
            return;
        };
        let (events, held) = ctx.input(|i| (i.events.clone(), i.modifiers));
        for e in events {
            match e {
                // Alt is escape before the character; on a Mac it types another one.
                Event::Text(t) if held.alt && !cfg!(target_os = "macos") => {
                    s.write(format!("\x1b{t}").as_bytes());
                }
                Event::Text(t) => s.write(t.as_bytes()),
                Event::Paste(t) => s.paste(&t),
                // Agents take a picture from the clipboard themselves when told to.
                Event::PasteImage(_) => s.write(&[0x16]),
                Event::Copy => match s.selected_text() {
                    Some(t) => {
                        ctx.copy_text(t);
                        s.clear_selection();
                    }
                    None if cfg!(target_os = "macos") => {}
                    None => s.write(&[3]),
                },
                Event::Cut if !cfg!(target_os = "macos") => s.write(&[0x18]),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } => match key {
                    Key::C if m.command && m.shift => {
                        if let Some(t) = s.selected_text() {
                            ctx.copy_text(t);
                        }
                    }
                    Key::V if m.command && m.shift => {
                        ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
                    }
                    _ => s.key(key, m),
                },
                _ => {}
            }
        }
    }

    /// Follows what the sessions did since the last frame, and keeps the window open while a
    /// shell is at work until the person agrees. `held`: something else keeps it open.
    pub fn follow(&mut self, ctx: &egui::Context, held: bool) {
        while let Some(a) = self.agents.as_ref().and_then(Agents::next) {
            self.appeared(ctx, a);
        }
        self.show_awaited(ctx);
        let shown = self.open.then_some(self.active);
        let mut ended = Vec::new();
        for (i, s) in self.sessions.iter_mut().enumerate() {
            if let Some(text) = s.poll() {
                ctx.copy_text(text);
                let note = Note::Did(format!("{} copied to the clipboard", s.label()));
                self.notes.push(note);
            }
            if shown == Some(i) {
                (s.activity, s.bell) = (false, false);
            }
            // The last words of an agent stay to be read, by who saw it at work.
            if s.left() || s.passed_by() {
                ended.push(i);
            }
        }
        for i in ended.into_iter().rev() {
            self.remove(ctx, i);
        }
        let leaving = ctx.input(|i| i.viewport().close_requested()) && !held;
        if leaving && self.closing != Some(Closing::Window) && !self.at_work().is_empty() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = Some(Closing::Window);
        }
    }

    /// What would end with the window.
    fn at_work(&self) -> Vec<&str> {
        let here = self.sessions.iter().filter(|s| s.agent().is_none());
        let busy = here.filter(|s| s.busy());
        busy.map(Session::label).collect()
    }

    fn remove(&mut self, ctx: &egui::Context, i: usize) {
        self.sessions.remove(i);
        if i < self.active || self.active == self.sessions.len() {
            self.active = self.active.saturating_sub(1);
        }
        if self.sessions.is_empty() {
            self.maximized = false;
            self.hide(ctx);
        }
        // It named a tab by its place.
        if matches!(self.closing, Some(Closing::Tab(_))) {
            self.closing = None;
        }
    }

    /// Asks before what is at work is stopped.
    pub fn question(&mut self, ctx: &egui::Context) {
        let Some(closing) = self.closing else { return };
        let (what, names) = match closing {
            Closing::Window => ("Close the window", self.at_work().join(", ")),
            Closing::Tab(i) => {
                let name = self.sessions.get(i).map(Session::label);
                ("Close the session", name.unwrap_or_default().to_owned())
            }
        };
        let agent = |i: usize| self.sessions.get(i).is_some_and(|s| s.agent().is_some());
        let agent = matches!(closing, Closing::Tab(i) if agent(i));
        let key = |k| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let (mut yes, mut no) = (key(Key::Y), key(Key::N) || key(Key::Escape));
        egui::Modal::new(Id::unique("terminal-question"))
            .frame(c::surface(None).inner_margin(egui::Margin::same(22)))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                let title = RichText::new(format!("{what}?"));
                ui.label(title.font(egui::FontId::new(16.0, theme::bold())));
                ui.add_space(8.0);
                let text = format!("Still running, and stopped by this: {names}");
                ui.label(RichText::new(text).color(theme::text2()));
                if agent {
                    ui.add_space(6.0);
                    let text = "It runs in the daemon: it also goes on with the terminal hidden, \
                                or the window closed.";
                    ui.label(RichText::new(text).color(theme::text3()));
                }
                ui.add_space(16.0);
                let row = vec2(ui.available_width(), 32.0);
                ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                    yes |= ui.add(c::Button::primary("Stop and close")).clicked();
                    ui.add(c::Kbd("y", false));
                    ui.add_space(8.0);
                    no |= ui.add(c::Button::new("Go back")).clicked();
                    ui.add(c::Kbd("n", false));
                });
            });
        match closing {
            Closing::Tab(i) if yes => {
                let agent = self.sessions.get(i).and_then(Session::agent);
                if let (Some(id), Some(agents)) = (agent, &self.agents) {
                    agents.stop(id);
                }
                self.remove(ctx, i);
            }
            // Asked for once more, it is no longer held back.
            Closing::Window if yes => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ if no => self.closing = None,
            _ => {}
        }
    }

    /// The tabs over the shown session's screen.
    pub fn show(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        self.tabs(ui);
        ui.add_space(4.0);
        self.screen(ui);
    }

    fn tabs(&mut self, ui: &mut Ui) {
        let row = vec2(ui.available_width(), 30.0);
        ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let button = |ui: &mut Ui, icon, tip: &str| ui.add(c::IconButton::new(icon, tip));
            if button(ui, Icon::ArrowDown, &format!("Hide ({KEY})")).clicked() {
                self.hide(ui.ctx());
            }
            let (icon, tip) = if self.maximized {
                (Icon::Collapse, "Back to the bottom")
            } else {
                (Icon::ArrowUp, "Over the whole page")
            };
            if button(ui, icon, tip).clicked() {
                self.maximized = !self.maximized;
                Self::focus(ui.ctx());
            }
            if button(ui, Icon::Plus, "New shell").clicked() {
                self.want_shell();
            }
            ui.add_space(8.0);
            let rest = ui.available_size();
            ui.allocate_ui_with_layout(rest, Layout::left_to_right(Align::Center), |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("terminal-tabs")
                    .show(ui, |ui| self.tab_row(ui));
            });
        });
    }

    fn tab_row(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut close = None;
        for (i, s) in self.sessions.iter().enumerate() {
            let (tab, x) = tab(ui, s, i == self.active);
            if x.clicked() || tab.middle_clicked() {
                close = Some(i);
            } else if tab.clicked() {
                self.active = i;
                Self::focus(ui.ctx());
            }
        }
        match close {
            Some(i) if self.sessions[i].busy() => self.closing = Some(Closing::Tab(i)),
            Some(i) => self.remove(ui.ctx(), i),
            None => {}
        }
    }

    fn screen(&mut self, ui: &mut Ui) {
        let (outer, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let r = ui.interact(outer, id(), Sense::click_and_drag());
        ui.painter()
            .rect_filled(outer, theme::R_WIDGET, theme::bg0());
        // Its program gets the keys that would move the focus elsewhere.
        let all = EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: true,
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(id(), all));
        if r.is_pointer_button_down_on() {
            r.request_focus();
        } else if r.has_focus() && ui.input(|i| i.pointer.any_pressed()) {
            r.surrender_focus();
        }
        let Some(s) = self.sessions.get_mut(self.active) else {
            return;
        };
        let (font, bold) = (
            egui::FontId::monospace(FONT_SIZE),
            theme::mono_bold(FONT_SIZE),
        );
        let cell = ui.ctx().fonts_mut(|f| {
            let height = (f.row_height(&font) + 2.0).round();
            (f.glyph_width(&font, 'M').max(1.0), height.max(1.0))
        });
        let inner = outer.shrink(PADDING);
        let fits = |room: f32, one: f32, least: u16| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (room / one).clamp(0.0, 1000.0) as u16;
            n.max(least)
        };
        let size = (
            fits(inner.height(), cell.1, 2),
            fits(inner.width(), cell.0, 10),
        );
        s.resize(size);
        let grid = Metrics {
            origin: inner.min.round(),
            cell,
            font,
            bold,
        };
        pointer(ui, &r, s, &grid, size, &mut self.wheel);
        let p = ui.painter_at(inner.expand(1.0));
        let (cells, cursor) = (s.selected_cells(), s.cursor());
        let cursor = cursor.map(|at| (at, r.has_focus()));
        s.prepared().paint(&p, &grid, &cells, cursor);
        notices(ui, inner, s);
    }
}

/// One tab, and its closing cross.
fn tab(ui: &mut Ui, s: &Session, on: bool) -> (Response, Response) {
    let color = if on { theme::text() } else { theme::text2() };
    let label: String = s.label().chars().take(40).collect();
    let text = ui
        .painter()
        .layout_no_wrap(label, theme::ui_font(12.5), color);
    let size = vec2(text.size().x + 52.0, 26.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let fill = if on {
        theme::bg3()
    } else if r.hovered() {
        theme::bg2()
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 8.0, fill);
    let dot = if s.exited() {
        theme::text3()
    } else if s.bell {
        theme::yellow()
    } else if s.activity {
        theme::blue()
    } else {
        theme::green()
    };
    let y = rect.center().y;
    let at = egui::pos2(rect.left() + 13.0, y);
    ui.painter().circle_filled(at, 3.5, dot);
    let at = egui::pos2(rect.left() + 24.0, y - text.size().y / 2.0);
    ui.painter().galley(at, text, color);
    let cross = Rect::from_center_size(egui::pos2(rect.right() - 14.0, y), vec2(18.0, 18.0));
    let x = ui.interact(cross, r.id.with("close"), Sense::click());
    let tone = if x.hovered() {
        theme::text()
    } else {
        theme::text3()
    };
    crate::icons::paint(ui.painter(), cross.shrink(5.0), Icon::Close, tone);
    let r = r.on_hover_text(s.tooltip());
    (r, x.on_hover_text("Close"))
}

/// Selecting, opening links and scrolling.
fn pointer(
    ui: &Ui,
    r: &Response,
    s: &mut Session,
    grid: &Metrics,
    (rows, cols): (u16, u16),
    wheel: &mut f32,
) {
    // A drag past an edge selects up to it.
    let at = |p: egui::Pos2| -> Pos {
        let of = |d: f32, one: f32, n: u16| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = (d / one).clamp(0.0, f32::from(n - 1)) as u16;
            i
        };
        let d = p - grid.origin;
        (of(d.y, grid.cell.1, rows), of(d.x, grid.cell.0, cols))
    };
    let command = ui.input(|i| i.modifiers.command);
    if let Some(p) = r.interact_pointer_pos() {
        let (row, col) = at(p);
        if r.drag_started_by(PointerButton::Primary) {
            let from = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
            s.select(at(from), (row, col));
        } else if r.dragged_by(PointerButton::Primary) {
            s.select_to((row, col));
        } else if r.double_clicked_by(PointerButton::Primary) {
            let (a, b) = pty::word_at(&s.row(row), col);
            s.select((row, a), (row, b));
        } else if r.clicked_by(PointerButton::Primary) {
            s.clear_selection();
            if command && let Some(url) = pty::link_at(&s.row(row), col) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
    }
    r.context_menu(|ui| {
        let selected = s.selected_text();
        let copy = egui::Button::new("Copy");
        if ui.add_enabled(selected.is_some(), copy).clicked() {
            ui.ctx().copy_text(selected.unwrap_or_default());
            ui.close();
        }
        if ui.button("Copy the screen").clicked() {
            ui.ctx().copy_text(s.text());
            ui.close();
        }
        if ui.button("Paste").clicked() {
            Dock::focus(ui.ctx());
            ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            ui.close();
        }
    });
    let Some((row, col)) = r.hover_pos().map(at) else {
        return;
    };
    let link = command && pty::link_at(&s.row(row), col).is_some();
    ui.ctx().set_cursor_icon(if link {
        CursorIcon::PointingHand
    } else {
        CursorIcon::Text
    });
    *wheel += ui.input(|i| i.smooth_scroll_delta().y);
    let lines = (*wheel / grid.cell.1).trunc();
    if lines != 0.0 {
        *wheel -= lines * grid.cell.1;
        #[allow(clippy::cast_possible_truncation)]
        s.wheel(lines as isize, (row, col));
    }
}

/// That the program ended, and how far the screen is scrolled back.
fn notices(ui: &Ui, inner: Rect, s: &Session) {
    let say = |at, align, text: String, color| {
        let font = theme::ui_font(11.5);
        let g = ui.painter().layout_no_wrap(text, font, color);
        let place = egui::Align2::anchor_size(align, at, g.size());
        let behind = place.expand2(vec2(8.0, 4.0));
        ui.painter().rect_filled(behind, 6.0, theme::bg3());
        ui.painter().galley(place.min, g, color);
    };
    if s.exited() {
        let (at, text) = (inner.right_bottom() - vec2(10.0, 6.0), s.end());
        say(at, egui::Align2::RIGHT_BOTTOM, text, theme::text2());
    }
    let back = s.scrolled();
    if back > 0 {
        let at = inner.right_top() + vec2(-10.0, 6.0);
        let text = format!("{back} lines back");
        say(at, egui::Align2::RIGHT_TOP, text, theme::yellow());
    }
}
