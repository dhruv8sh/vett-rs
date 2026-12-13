//! The screens. Every tap becomes a [`Msg`]; effects go to the shell.

use eframe::egui::{self, RichText};
use vett_mobile::{Connection, Dashboard, Effect, Msg};

use crate::demo;

/// Smallest touch target, in points (Material guidance is 48dp).
const TOUCH: f32 = 48.0;

pub struct MobileApp {
    dashboard: Dashboard,
}

impl MobileApp {
    /// The app fed by canned data instead of a daemon.
    pub fn demo() -> Self {
        let mut app = Self {
            dashboard: Dashboard::default(),
        };
        app.send(Msg::Connected);
        app
    }

    fn send(&mut self, msg: Msg) {
        let mut queue = vec![msg];
        while let Some(msg) = queue.pop() {
            for effect in self.dashboard.update(msg) {
                queue.push(match effect {
                    Effect::FetchProjects => Msg::Projects(demo::projects()),
                    Effect::FetchTasks { .. } => Msg::Tasks(demo::tasks()),
                });
            }
        }
    }
}

pub fn apply_touch_style(ctx: &egui::Context) {
    ctx.global_style_mut(|style| {
        style.spacing.interact_size.y = TOUCH;
        style.spacing.button_padding = egui::vec2(16.0, 12.0);
        style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        for (text_style, size) in [
            (egui::TextStyle::Body, 17.0),
            (egui::TextStyle::Button, 17.0),
            (egui::TextStyle::Heading, 24.0),
            (egui::TextStyle::Small, 13.0),
        ] {
            if let Some(font) = style.text_styles.get_mut(&text_style) {
                font.size = size;
            }
        }
    });
}

impl eframe::App for MobileApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut picked = None;
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.heading("vett");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(connection_label(self.dashboard.connection()));
                });
            });
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let selected = self.dashboard.selected().map(|p| p.id.clone());
                    for project in self.dashboard.projects() {
                        let on = selected.as_deref() == Some(project.id.as_str());
                        if ui.selectable_label(on, &project.name).clicked() {
                            picked = Some(project.id.clone());
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let tasks = self.dashboard.tasks();
                if tasks.is_empty() {
                    ui.label("No tasks.");
                }
                for task in tasks {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new(&task.name).strong());
                        ui.horizontal(|ui| {
                            ui.small(&task.status);
                            ui.small(&task.priority);
                            if let Some(pr) = task.pr_number {
                                ui.small(format!("#{pr}"));
                            }
                        });
                    });
                }
            });
        });
        if let Some(id) = picked {
            self.send(Msg::SelectProject(id));
        }
    }
}

fn connection_label(connection: &Connection) -> String {
    match connection {
        Connection::Connecting => "connecting…".to_string(),
        Connection::Connected => "demo data".to_string(),
        Connection::Offline(why) => format!("offline: {why}"),
    }
}
