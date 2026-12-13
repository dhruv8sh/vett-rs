//! The screens. Every tap becomes a [`Msg`]; effects go to the shell.

use eframe::egui::{self, Color32, RichText};
use vett_api::{PullRequestDto, TaskDto};
use vett_mobile::badges::{self, Badge, Tone};
use vett_mobile::{Connection, Dashboard, Effect, Msg, Screen, Tab};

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
        app.send(Msg::Connected, None);
        app
    }

    fn send(&mut self, msg: Msg, ctx: Option<&egui::Context>) {
        let mut queue = vec![msg];
        while let Some(msg) = queue.pop() {
            for effect in self.dashboard.update(msg) {
                match effect {
                    Effect::FetchProjects => queue.push(Msg::Projects(demo::projects())),
                    Effect::FetchTasks { .. } => queue.push(Msg::Tasks(demo::tasks())),
                    Effect::FetchPrs { .. } => queue.push(Msg::Prs(demo::prs())),
                    Effect::Exit => {
                        if let Some(ctx) = ctx {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                }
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
        let ctx = ui.ctx().clone();
        let mut msgs = Vec::new();
        // winit maps Android's back button to BrowserBack; Escape is the desktop preview's.
        if ctx.input(|i| i.key_pressed(egui::Key::BrowserBack) || i.key_pressed(egui::Key::Escape))
        {
            msgs.push(Msg::Back);
        }
        match self.dashboard.screen().cloned() {
            None => self.home(ui, &mut msgs),
            Some(Screen::Task { id }) => {
                detail_header(ui, "Task", &mut msgs);
                egui::CentralPanel::default().show(ui, |ui| match self.dashboard.task(&id) {
                    Some(task) => task_detail(ui, task),
                    None => {
                        ui.label("This task is gone.");
                    }
                });
            }
            Some(Screen::Pr { repo, number }) => {
                detail_header(ui, &format!("#{number}"), &mut msgs);
                egui::CentralPanel::default().show(ui, |ui| {
                    match self.dashboard.pr(&repo, number) {
                        Some(pr) => pr_detail(ui, pr),
                        None => {
                            ui.label("This pull request is gone.");
                        }
                    }
                });
            }
        }
        for msg in msgs {
            self.send(msg, Some(&ctx));
        }
    }
}

impl MobileApp {
    fn home(&self, ui: &mut egui::Ui, msgs: &mut Vec<Msg>) {
        let d = &self.dashboard;
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.heading("vett");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⟳").clicked() {
                        msgs.push(Msg::Refresh);
                    }
                    ui.label(connection_label(d.connection()));
                });
            });
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let selected = d.selected().map(|p| p.id.as_str());
                    for project in d.projects() {
                        let on = selected == Some(project.id.as_str());
                        if ui.selectable_label(on, &project.name).clicked() {
                            msgs.push(Msg::SelectProject(project.id.clone()));
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });
        egui::Panel::bottom("tabs").show(ui, |ui| {
            ui.columns(2, |cols| {
                for (col, (tab, label)) in cols
                    .iter_mut()
                    .zip([(Tab::Tasks, "Tasks"), (Tab::Prs, "Pull requests")])
                {
                    let button = egui::Button::selectable(d.tab() == tab, label)
                        .min_size(egui::vec2(col.available_width(), TOUCH));
                    if col.add(button).clicked() {
                        msgs.push(Msg::SelectTab(tab));
                    }
                }
            });
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match d.tab() {
                Tab::Tasks => {
                    let tasks = d.tasks();
                    if tasks.is_empty() {
                        ui.label("No tasks.");
                    }
                    for task in tasks {
                        if task_row(ui, task) {
                            msgs.push(Msg::Open(Screen::Task {
                                id: task.id.clone(),
                            }));
                        }
                    }
                }
                Tab::Prs => {
                    let prs = d.prs();
                    if prs.is_empty() {
                        ui.label("No open pull requests.");
                    }
                    for pr in prs {
                        if pr_row(ui, pr) {
                            msgs.push(Msg::Open(Screen::Pr {
                                repo: pr.repo.clone(),
                                number: pr.number,
                            }));
                        }
                    }
                }
            });
        });
    }
}

fn detail_header(ui: &mut egui::Ui, title: &str, msgs: &mut Vec<Msg>) {
    egui::Panel::top("detail-header").show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.button("←").clicked() {
                msgs.push(Msg::Back);
            }
            ui.heading(title);
        });
    });
}

/// A tappable card; true when tapped.
fn card(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) -> bool {
    let response = egui::Frame::group(ui.style())
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        })
        .response;
    response.interact(egui::Sense::click()).clicked()
}

fn task_row(ui: &mut egui::Ui, task: &TaskDto) -> bool {
    card(ui, |ui| {
        ui.label(RichText::new(&task.name).strong());
        ui.horizontal_wrapped(|ui| {
            badge(ui, &badges::task_status(&task.status));
            ui.small(&task.priority);
            if let Some(pr) = task.pr_number {
                ui.small(format!("#{pr}"));
            }
        });
    })
}

fn pr_row(ui: &mut egui::Ui, pr: &PullRequestDto) -> bool {
    card(ui, |ui| {
        ui.label(RichText::new(format!("#{} {}", pr.number, pr.title)).strong());
        ui.horizontal_wrapped(|ui| {
            pr_badges(ui, pr);
            ui.small(&pr.author);
        });
    })
}

fn pr_badges(ui: &mut egui::Ui, pr: &PullRequestDto) {
    if pr.draft {
        badge(
            ui,
            &Badge {
                text: "draft".into(),
                tone: Tone::Quiet,
            },
        );
    }
    if let Some(b) = badges::ci(pr.ci_status.as_ref()) {
        badge(ui, &b);
    }
    if let Some(b) = badges::review(pr.review_status.as_ref()) {
        badge(ui, &b);
    }
    if pr.mergeable == "conflicting" {
        badge(
            ui,
            &Badge {
                text: "conflict".into(),
                tone: Tone::Bad,
            },
        );
    }
}

fn task_detail(ui: &mut egui::Ui, task: &TaskDto) {
    ui.heading(&task.name);
    ui.horizontal_wrapped(|ui| {
        badge(ui, &badges::task_status(&task.status));
        ui.small(&task.priority);
        ui.small(&task.kind);
    });
    field(ui, "Branch", &task.branch);
    field(ui, "Base", &task.base);
    if let Some(pr) = task.pr_number {
        field(ui, "Pull request", &format!("#{pr}"));
    }
    if let Some(issue) = task.issue {
        field(ui, "Issue", &format!("#{issue}"));
    }
    field(ui, "Updated", &task.updated_at);
}

fn pr_detail(ui: &mut egui::Ui, pr: &PullRequestDto) {
    ui.heading(&pr.title);
    ui.horizontal_wrapped(|ui| pr_badges(ui, pr));
    field(ui, "Author", &pr.author);
    field(ui, "Branch", &format!("{} → {}", pr.head_ref, pr.base_ref));
    if let Some(ci) = &pr.ci_status {
        for check in &ci.failed {
            field(ui, "Failing", &check.name);
        }
    }
    if let Some(n) = pr.unresolved_threads {
        field(ui, "Unresolved threads", &n.to_string());
    }
    field(ui, "Updated", &pr.updated_at);
    ui.hyperlink_to("Open on GitHub", &pr.url);
}

fn field(ui: &mut egui::Ui, name: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).weak());
        ui.label(value);
    });
}

fn badge(ui: &mut egui::Ui, badge: &Badge) {
    let color = match badge.tone {
        Tone::Good => Color32::from_rgb(0x2e, 0xa0, 0x43),
        Tone::Bad => Color32::from_rgb(0xd0, 0x3a, 0x3a),
        Tone::Waiting => Color32::from_rgb(0xc9, 0x8a, 0x10),
        Tone::Quiet => ui.visuals().weak_text_color(),
    };
    ui.label(RichText::new(&badge.text).small().color(color));
}

fn connection_label(connection: &Connection) -> String {
    match connection {
        Connection::Connecting => "connecting…".to_string(),
        Connection::Connected => "demo data".to_string(),
        Connection::Offline(why) => format!("offline: {why}"),
    }
}
