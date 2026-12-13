//! The window: status bar, projects sidebar, tasks table, event console.

use eframe::egui::{self, Align, Layout, RichText, Sense};

use crate::daemon::{Daemon, Msg};
use crate::state::{self, Link, State};
use crate::theme;

pub struct App {
    daemon: Daemon,
    state: State,
}

impl App {
    pub fn new(daemon: Daemon) -> Self {
        let state = State::new(daemon.socket.display().to_string());
        daemon.refresh();
        daemon.watch_events();
        Self { daemon, state }
    }

    fn drain(&mut self) {
        let mut again = false;
        while let Ok(msg) = self.daemon.rx.try_recv() {
            match msg {
                Msg::Snapshot(Ok(s)) => {
                    self.state.link = Link::Up(s.health);
                    self.state.set_projects(s.projects);
                    self.state.tasks = s.tasks;
                }
                Msg::Snapshot(Err(e)) => self.state.link = Link::Down(format!("{e:#}")),
                Msg::Event(ev) => {
                    again |= state::refreshes(&ev.kind);
                    self.state.push_event(ev);
                }
            }
        }
        if again {
            self.daemon.refresh();
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        let (dot, label) = match &self.state.link {
            Link::Connecting => (theme::YELLOW, "connecting…".to_string()),
            Link::Up(h) => (theme::GREEN, format!("vettd {} · pid {}", h.version, h.pid)),
            Link::Down(e) => (theme::RED, format!("down · {e}")),
        };
        ui.horizontal_centered(|ui| {
            ui.label(RichText::new("▲ vett").color(theme::ACCENT).strong());
            ui.label(RichText::new("●").color(dot));
            ui.label(label);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("⟳ refresh").clicked() {
                    self.daemon.refresh();
                }
                ui.label(RichText::new(&self.state.socket).color(theme::DIM));
            });
        });
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        header(ui, "PROJECTS", None);
        let all = self.state.selected.is_none();
        if ui.selectable_label(all, "* all").clicked() {
            self.state.selected = None;
        }
        let mut pick = None;
        for (i, p) in self.state.projects.iter().enumerate() {
            let on = self.state.selected == Some(i);
            if ui.selectable_label(on, &p.name).clicked() {
                pick = Some(i);
            }
        }
        if pick.is_some() {
            self.state.selected = pick;
        }
    }

    fn tasks(&self, ui: &mut egui::Ui) {
        let tasks = self.state.visible_tasks();
        ui.horizontal(|ui| {
            header(ui, "TASKS", Some(tasks.len()));
            for (s, n) in self.state.status_counts() {
                ui.label(RichText::new(format!("{s}:{n}")).color(theme::status(&s)));
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("tasks")
            .auto_shrink(false)
            .show(ui, |ui| {
                egui::Grid::new("tasks-grid")
                    .striped(true)
                    .num_columns(5)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        for h in ["STATUS", "PRIO", "PR", "BRANCH", "NAME"] {
                            ui.label(RichText::new(h).color(theme::DIM).small());
                        }
                        ui.end_row();
                        for t in &tasks {
                            ui.label(RichText::new(&t.status).color(theme::status(&t.status)));
                            ui.label(RichText::new(&t.priority).color(prio(&t.priority)));
                            ui.label(t.pr_number.map_or("-".into(), |n| format!("#{n}")));
                            ui.label(RichText::new(&t.branch).color(theme::DIM));
                            ui.add(egui::Label::new(&t.name).truncate())
                                .on_hover_text(&t.worktree);
                            ui.end_row();
                        }
                    });
                if tasks.is_empty() {
                    ui.label(RichText::new("// no tasks").color(theme::DIM));
                }
            });
    }

    fn console(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            header(ui, "EVENTS", Some(self.state.log.len()));
            ui.label(
                RichText::new("live · newest first")
                    .color(theme::DIM)
                    .small(),
            );
        });
        egui::ScrollArea::vertical()
            .id_salt("console")
            .auto_shrink(false)
            .show(ui, |ui| {
                for e in self.state.log.iter().rev() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(state::clock(&e.at)).color(theme::DIM));
                        ui.label(RichText::new(format!("#{:<5}", e.seq)).color(theme::DIM));
                        ui.label(
                            RichText::new(format!("{:<22}", e.kind)).color(theme::status(&e.kind)),
                        );
                        ui.label(e.project.as_deref().unwrap_or("-"));
                        let payload = e.payload.to_string();
                        ui.add(
                            egui::Label::new(RichText::new(payload).color(theme::DIM).small())
                                .truncate()
                                .sense(Sense::hover()),
                        );
                    });
                }
            });
    }
}

fn header(ui: &mut egui::Ui, label: &str, count: Option<usize>) {
    ui.label(RichText::new(label).color(theme::DIM).strong());
    if let Some(n) = count {
        ui.label(RichText::new(n.to_string()).color(theme::ACCENT));
    }
}

fn prio(p: &str) -> egui::Color32 {
    match p {
        "urgent" => theme::RED,
        "high" => theme::YELLOW,
        _ => theme::DIM,
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        let frame = |fill| {
            egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(10, 6))
        };
        egui::Panel::top("status")
            .frame(frame(theme::PANEL))
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("console")
            .resizable(true)
            .default_size(200.0)
            .frame(frame(theme::PANEL))
            .show(ui, |ui| self.console(ui));
        egui::Panel::left("projects")
            .resizable(true)
            .default_size(190.0)
            .frame(frame(theme::PANEL))
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default()
            .frame(frame(theme::BG))
            .show(ui, |ui| self.tasks(ui));
    }
}
