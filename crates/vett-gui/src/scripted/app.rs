//! The window: tab bar, query field, project focus, toasts, the confirmation dialog, the
//! diagnostics panel and the active tab's view.

use std::time::Duration;

use eframe::egui::{self, RichText, Ui};

use super::keys;
use super::render::{self, Cx, FormBuffers};
use super::session::{Bridge, ToUi};
use super::shell::{Body, Command, Frame, Level, Status, UiEffect};
use crate::theme;

const TOAST_SECS: u64 = 6;

pub struct ScriptedApp {
    bridge: Bridge,
    frame: Frame,
    query: String,
    focus_query: bool,
    forms: FormBuffers,
    show_diagnostics: bool,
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
        }
    }

    fn send(&self, c: Command) {
        let _ = self.bridge.commands.send(c);
    }

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(u) = self.bridge.updates.try_recv() {
            match u {
                ToUi::Frame(f) => {
                    let query_changed =
                        f.query != self.frame.query || f.active != self.frame.active;
                    self.frame = *f;
                    if query_changed {
                        self.query.clone_from(&self.frame.query);
                    }
                    self.forms.sync(&self.frame);
                }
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
            }
        }
    }

    fn keys(&self, ctx: &egui::Context) {
        let typing = ctx.memory(|m| m.focused().is_some());
        if typing {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for k in keys::keys(&events) {
            self.send(Command::Key(k));
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let tabs = self.frame.tabs.clone();
            for (id, title) in tabs {
                let on = self.frame.active.as_ref() == Some(&id);
                if ui
                    .selectable_label(on, RichText::new(&title).strong())
                    .clicked()
                {
                    self.send(Command::SelectTab(id));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = self.frame.diagnostics.len();
                let label = if n == 0 {
                    "diagnostics".to_owned()
                } else {
                    format!("diagnostics ({n})")
                };
                ui.toggle_value(&mut self.show_diagnostics, label);
                self.focus_picker(ui);
                match &self.frame.status {
                    Status::Connected => {
                        ui.label(RichText::new("connected").color(theme::GREEN).small());
                    }
                    Status::Connecting { attempt, error } => {
                        let t = match error {
                            Some(e) => format!("reconnecting ({attempt}): {e}"),
                            None => "connecting".into(),
                        };
                        ui.label(RichText::new(t).color(theme::YELLOW).small());
                    }
                }
            });
        });
    }

    fn focus_picker(&self, ui: &mut Ui) {
        let focus = self.frame.focus.clone();
        let text = if focus.is_empty() {
            "all projects".to_owned()
        } else {
            focus.join(", ")
        };
        egui::ComboBox::from_id_salt("scripted-focus")
            .selected_text(text)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(focus.is_empty(), "all projects")
                    .clicked()
                {
                    self.send(Command::SetFocus(Vec::new()));
                }
                for p in &self.frame.projects {
                    let on = focus.contains(p);
                    if ui.selectable_label(on, p).clicked() {
                        let mut next: Vec<String> =
                            focus.iter().filter(|f| *f != p).cloned().collect();
                        if !on {
                            next.push(p.clone());
                        }
                        self.send(Command::SetFocus(next));
                    }
                }
            });
    }

    fn query_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("/").monospace().color(theme::TEXT3));
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("filter, e.g. state:open sort:-updated")
                    .desired_width(f32::INFINITY),
            );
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
        });
        for p in &self.frame.problems {
            ui.label(RichText::new(p).small().color(theme::YELLOW));
        }
    }

    fn toasts(&self, ctx: &egui::Context) {
        let live: Vec<_> = self
            .frame
            .toasts
            .iter()
            .filter(|t| t.at.elapsed() < Duration::from_secs(TOAST_SECS))
            .collect();
        if live.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        egui::Area::new(egui::Id::unique("scripted-toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -16.0])
            .show(ctx, |ui| {
                for t in live {
                    let c = match t.level {
                        Level::Info => theme::BLUE,
                        Level::Success => theme::GREEN,
                        Level::Error => theme::RED,
                    };
                    let r = egui::Frame::new()
                        .fill(theme::BG3)
                        .stroke(egui::Stroke::new(1.0, c))
                        .corner_radius(8)
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            ui.label(RichText::new(&t.text).color(theme::TEXT));
                        });
                    if r.response.interact(egui::Sense::click()).clicked() {
                        self.send(Command::DismissToast(t.id));
                    }
                }
            });
    }

    fn confirm(&self, ctx: &egui::Context) {
        let Some(c) = &self.frame.confirm else {
            return;
        };
        egui::Modal::new(egui::Id::unique("scripted-confirm")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(format!("Run `{}`?", c.action));
            ui.label(RichText::new(format!("on {}", c.tab)).color(theme::TEXT3));
            ui.separator();
            if c.effects.is_empty() {
                ui.label("No recorded effects.");
            } else {
                ui.label(RichText::new("Effects").strong());
                for e in &c.effects {
                    ui.label(format!("• {e}"));
                }
            }
            egui::CollapsingHeader::new("Preview").show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(&c.preview).monospace().small());
                    });
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Run (y)").clicked() {
                    self.send(Command::Confirm(true));
                }
                if ui.button("Cancel (n)").clicked() {
                    self.send(Command::Confirm(false));
                }
            });
        });
    }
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
        let ctx = ui.ctx().clone();
        self.pump(&ctx);
        self.keys(&ctx);
        egui::Panel::top("scripted-header").show(ui, |ui| {
            self.header(ui);
            self.query_bar(ui);
        });
        if self.show_diagnostics {
            egui::Panel::bottom("scripted-diagnostics")
                .resizable(true)
                .default_size(160.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if self.frame.diagnostics.is_empty() {
                            ui.label(RichText::new("no diagnostics").color(theme::TEXT3));
                        }
                        for d in &self.frame.diagnostics {
                            ui.label(RichText::new(d).monospace().small());
                        }
                    });
                });
        }
        egui::CentralPanel::default().show(ui, |ui| match &self.frame.body {
            Body::Loading => {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("loading…").color(theme::TEXT3));
                });
            }
            Body::None => {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("no tabs: run `vett lua sync` to install vett's packages, or check init.luau").color(theme::TEXT3));
                });
            }
            Body::Error(e) => {
                ui.label(RichText::new(e).monospace().color(theme::RED));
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
        });
        self.toasts(&ctx);
        self.confirm(&ctx);
    }
}
