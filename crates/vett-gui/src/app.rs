//! The window: status bar, tabs and filter, projects sidebar, the list, an inspector for the
//! selected row, and the event console.

use eframe::egui::{self, Align, Color32, Key, Layout, RichText, Sense};
use vett_api::{ReviewDto, TaskDto};

use crate::daemon::{Daemon, Msg};
use crate::state::{self, Link, Notice, Sel, State, Tab};
use crate::theme;

pub struct App {
    daemon: Daemon,
    state: State,
    /// The review the user asked to post, waiting for the confirm dialog.
    confirm_post: Option<String>,
    focus_filter: bool,
}

impl App {
    pub fn new(daemon: Daemon) -> Self {
        let state = State::new(daemon.socket.display().to_string());
        daemon.refresh();
        daemon.watch_events();
        Self {
            daemon,
            state,
            confirm_post: None,
            focus_filter: false,
        }
    }

    fn drain(&mut self) {
        let mut again = false;
        while let Ok(msg) = self.daemon.rx.try_recv() {
            match msg {
                Msg::Snapshot(Ok(s)) => {
                    self.state.link = Link::Up(s.health);
                    self.state.set_projects(s.projects);
                    self.state.tasks = s.tasks;
                    self.state.reviews = s.reviews;
                }
                Msg::Snapshot(Err(e)) => self.state.link = Link::Down(format!("{e:#}")),
                Msg::Event(ev) => {
                    again |= state::refreshes(&ev.kind);
                    self.state.push_event(ev);
                }
                Msg::Done(id, res) => {
                    self.state.busy.retain(|b| *b != id);
                    self.state.notice = Some(match res {
                        Ok(text) => Notice { ok: true, text },
                        Err(e) => Notice {
                            ok: false,
                            text: format!("{e:#}"),
                        },
                    });
                    again = true;
                }
            }
        }
        if again {
            self.daemon.refresh();
        }
    }

    /// Shortcuts, when no text field has the keyboard.
    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                ctx.memory_mut(egui::Memory::stop_text_input);
            }
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(Key::Num1) {
                self.state.tab = Tab::Tasks;
            }
            if i.key_pressed(Key::Num2) {
                self.state.tab = Tab::Reviews;
            }
            if i.key_pressed(Key::J) || i.key_pressed(Key::ArrowDown) {
                self.state.step(1);
            }
            if i.key_pressed(Key::K) || i.key_pressed(Key::ArrowUp) {
                self.state.step(-1);
            }
            if i.key_pressed(Key::Escape) {
                self.state.sel = None;
            }
            if i.key_pressed(Key::Slash) {
                self.focus_filter = true;
            }
        });
        if ctx.input(|i| i.key_pressed(Key::R)) {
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
            if let Some(n) = &self.state.notice {
                let (mark, c) = if n.ok {
                    ("✔", theme::GREEN)
                } else {
                    ("✖", theme::RED)
                };
                ui.separator();
                ui.label(RichText::new(format!("{mark} {}", n.text)).color(c));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("⟳ refresh").on_hover_text("r").clicked() {
                    self.daemon.refresh();
                }
                ui.label(RichText::new(&self.state.socket).color(theme::DIM));
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let tabs = [
                (Tab::Tasks, "1 tasks", self.state.visible_tasks().len()),
                (
                    Tab::Reviews,
                    "2 reviews",
                    self.state.visible_reviews().len(),
                ),
            ];
            for (tab, label, n) in tabs {
                let on = self.state.tab == tab;
                let text = RichText::new(format!("{label} {n}")).color(if on {
                    theme::TEXT
                } else {
                    theme::DIM
                });
                if ui.selectable_label(on, text).clicked() {
                    self.state.tab = tab;
                }
            }
            ui.separator();
            ui.label(RichText::new("filter").color(theme::DIM));
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.state.filter)
                    .hint_text("/ to search")
                    .desired_width(260.0),
            );
            if std::mem::take(&mut self.focus_filter) {
                edit.request_focus();
            }
            if !self.state.filter.is_empty() && ui.small_button("✕").clicked() {
                self.state.filter.clear();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("j/k move · esc clear · r refresh")
                        .color(theme::DIM)
                        .small(),
                );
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
            if ui
                .selectable_label(on, &p.name)
                .on_hover_text(&p.root)
                .clicked()
            {
                pick = Some(i);
            }
        }
        if pick.is_some() {
            self.state.selected = pick;
        }
    }

    fn tasks(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (s, n) in self.state.status_counts() {
                ui.label(RichText::new(format!("{s}:{n}")).color(theme::status(&s)));
            }
        });
        let mut clicked = None;
        let sel = self.state.sel.clone();
        let rows: Vec<Row> = self
            .state
            .visible_tasks()
            .into_iter()
            .map(|t| Row {
                sel: Sel::Task(t.id.clone()),
                cells: vec![
                    (t.status.clone(), theme::status(&t.status)),
                    (t.priority.clone(), prio(&t.priority)),
                    (
                        t.pr_number.map_or("-".into(), |n| format!("#{n}")),
                        theme::TEXT,
                    ),
                    (t.branch.clone(), theme::DIM),
                    (t.name.clone(), theme::TEXT),
                ],
            })
            .collect();
        table(
            ui,
            "tasks",
            &["STATUS", "PRIO", "PR", "BRANCH", "NAME"],
            &rows,
            sel.as_ref(),
            &mut clicked,
        );
        if clicked.is_some() {
            self.state.sel = clicked;
        }
    }

    fn reviews(&mut self, ui: &mut egui::Ui) {
        let mut clicked = None;
        let sel = self.state.sel.clone();
        let rows: Vec<Row> = self
            .state
            .visible_reviews()
            .into_iter()
            .map(|r| Row {
                sel: Sel::Review(r.id.clone()),
                cells: vec![
                    (r.state.clone(), theme::status(&r.state)),
                    (r.short_id.clone(), theme::DIM),
                    (
                        format!("{}#{}", short_repo(&r.repo), r.number),
                        theme::ACCENT,
                    ),
                    (verdict(r).0.to_string(), verdict(r).1),
                    (r.author.clone(), theme::DIM),
                    (r.title.clone(), theme::TEXT),
                ],
            })
            .collect();
        table(
            ui,
            "reviews",
            &["STATE", "ID", "PR", "VERDICT", "AUTHOR", "TITLE"],
            &rows,
            sel.as_ref(),
            &mut clicked,
        );
        if clicked.is_some() {
            self.state.sel = clicked;
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("inspector")
            .auto_shrink(false)
            .show(ui, |ui| {
                if let Some(t) = self.state.selected_task().cloned() {
                    inspect_task(ui, &t);
                } else if let Some(r) = self.state.selected_review().cloned() {
                    self.inspect_review(ui, &r);
                }
            });
    }

    fn inspect_review(&mut self, ui: &mut egui::Ui, r: &ReviewDto) {
        header(ui, "REVIEW", None);
        ui.label(RichText::new(&r.title).strong());
        ui.hyperlink_to(format!("{}#{} ↗", r.repo, r.number), &r.url);
        kv_grid(
            ui,
            "review-kv",
            &[
                ("state", r.state.clone()),
                ("id", r.id.clone()),
                ("author", r.author.clone()),
                ("base", r.base_ref.clone()),
                ("head", r.head_sha.chars().take(12).collect()),
                ("effort", r.effort.clone()),
                ("model", r.model.clone().unwrap_or_else(|| "default".into())),
                ("agents", r.agents.to_string()),
                ("priority", r.priority.clone()),
                ("queued", r.queued_at.clone()),
                (
                    "finished",
                    r.finished_at.clone().unwrap_or_else(|| "-".into()),
                ),
                ("posted", r.posted_at.clone().unwrap_or_else(|| "-".into())),
                (
                    "cost",
                    r.cost_usd.map_or("-".into(), |c| format!("${c:.2}")),
                ),
                ("log", r.log.clone()),
            ],
        );
        if let Some(reason) = &r.reason {
            ui.label(RichText::new(reason).color(theme::RED));
        }

        let busy = self.state.busy.contains(&r.id);
        ui.horizontal(|ui| {
            if state::can_post(&r.state)
                && ui
                    .add_enabled(!busy, egui::Button::new("⇪ post to GitHub"))
                    .clicked()
            {
                self.confirm_post = Some(r.id.clone());
            }
            if state::can_cancel(&r.state) {
                let label = if r.state == "drafted" {
                    "✕ discard"
                } else {
                    "■ cancel"
                };
                if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                    self.state.busy.push(r.id.clone());
                    self.daemon.cancel_review(r.id.clone());
                }
            }
            if busy {
                ui.spinner();
            }
        });

        if let Some(d) = &r.draft {
            ui.separator();
            ui.horizontal(|ui| {
                header(ui, "DRAFT", Some(d.comments.len()));
                let (v, c) = verdict(r);
                ui.label(RichText::new(v).color(c).strong());
            });
            ui.label(&d.summary);
            for c in &d.comments {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(theme::BG)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER))
                    .inner_margin(6)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&c.severity)
                                    .color(severity(&c.severity))
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(format!("{}:{}", c.path, c.line))
                                    .color(theme::ACCENT),
                            );
                        });
                        ui.label(&c.body);
                    });
            }
        }
        raw_json(ui, r);
    }

    fn confirm(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_post.clone() else {
            return;
        };
        let Some(r) = self.state.reviews.iter().find(|r| r.id == id).cloned() else {
            self.confirm_post = None;
            return;
        };
        let modal = egui::Modal::new(egui::Id::unique("confirm-post")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new("Post this review to GitHub?").strong());
            ui.label(format!("{}#{} · {}", r.repo, r.number, r.title));
            if let Some(d) = &r.draft {
                ui.label(
                    RichText::new(format!("{} with {} comments", d.verdict, d.comments.len()))
                        .color(theme::DIM),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("post").color(theme::GREEN))
                    .clicked()
                {
                    if let Some(d) = r.draft.clone() {
                        self.state.busy.push(r.id.clone());
                        self.daemon.post_review(r.id.clone(), d);
                    }
                    self.confirm_post = None;
                }
                if ui.button("cancel").clicked() {
                    self.confirm_post = None;
                }
            });
        });
        if modal.should_close() {
            self.confirm_post = None;
        }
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
                        ui.add(
                            egui::Label::new(
                                RichText::new(e.payload.to_string())
                                    .color(theme::DIM)
                                    .small(),
                            )
                            .truncate()
                            .sense(Sense::hover()),
                        );
                    });
                }
            });
    }
}

struct Row {
    sel: Sel,
    cells: Vec<(String, Color32)>,
}

/// A striped, clickable grid; the last column truncates so the others stay visible.
fn table(
    ui: &mut egui::Ui,
    id: &str,
    heads: &[&str],
    rows: &[Row],
    sel: Option<&Sel>,
    clicked: &mut Option<Sel>,
) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink(false)
        .show(ui, |ui| {
            egui::Grid::new(id)
                .striped(true)
                .num_columns(heads.len())
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    for h in heads {
                        ui.label(RichText::new(*h).color(theme::DIM).small());
                    }
                    ui.end_row();
                    for row in rows {
                        let on = sel == Some(&row.sel);
                        let last = row.cells.len() - 1;
                        for (i, (text, color)) in row.cells.iter().enumerate() {
                            let mut rt = RichText::new(text).color(*color);
                            if on {
                                rt = rt.background_color(theme::RAISED);
                            }
                            let mut label = egui::Label::new(rt).sense(Sense::click());
                            if i == last {
                                label = label.truncate();
                            }
                            if ui.add(label).clicked() {
                                *clicked = Some(row.sel.clone());
                            }
                        }
                        ui.end_row();
                    }
                });
            if rows.is_empty() {
                ui.label(RichText::new("// nothing here").color(theme::DIM));
            }
        });
}

fn inspect_task(ui: &mut egui::Ui, t: &TaskDto) {
    header(ui, "TASK", None);
    ui.label(RichText::new(&t.name).strong());
    kv_grid(
        ui,
        "task-kv",
        &[
            ("status", t.status.clone()),
            ("id", t.id.clone()),
            ("project", t.project.clone()),
            ("slug", t.slug.clone()),
            ("kind", t.kind.clone()),
            ("priority", t.priority.clone()),
            ("owner", t.owner.clone().unwrap_or_else(|| "-".into())),
            ("branch", t.branch.clone()),
            ("base", t.base.clone()),
            ("pr", t.pr_number.map_or("-".into(), |n| format!("#{n}"))),
            ("issue", t.issue.map_or("-".into(), |n| format!("#{n}"))),
            ("owns", t.owned_paths.join(", ")),
            ("created", t.created_at.clone()),
            ("updated", t.updated_at.clone()),
        ],
    );
    ui.horizontal(|ui| {
        ui.label(RichText::new(&t.worktree).color(theme::DIM).small());
        if ui.small_button("copy").clicked() {
            ui.ctx().copy_text(t.worktree.clone());
        }
    });
    if let Some(n) = t.pr_number
        && !t.repo.is_empty()
    {
        ui.hyperlink_to(
            format!("{}#{n} ↗", t.repo),
            format!("https://github.com/{}/pull/{n}", t.repo),
        );
    }
    raw_json(ui, t);
}

fn kv_grid(ui: &mut egui::Ui, id: &str, rows: &[(&str, String)]) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(*k).color(theme::DIM));
                ui.add(egui::Label::new(v.as_str()).wrap());
                ui.end_row();
            }
        });
}

fn raw_json(ui: &mut egui::Ui, value: &impl serde::Serialize) {
    ui.add_space(6.0);
    egui::CollapsingHeader::new(RichText::new("raw json").color(theme::DIM))
        .id_salt("raw")
        .show(ui, |ui| {
            let text = serde_json::to_string_pretty(value).unwrap_or_default();
            ui.label(RichText::new(text).small().color(theme::TEXT));
        });
}

fn header(ui: &mut egui::Ui, label: &str, count: Option<usize>) {
    ui.label(RichText::new(label).color(theme::DIM).strong());
    if let Some(n) = count {
        ui.label(RichText::new(n.to_string()).color(theme::ACCENT));
    }
}

fn prio(p: &str) -> Color32 {
    match p {
        "urgent" => theme::RED,
        "high" => theme::YELLOW,
        _ => theme::DIM,
    }
}

fn severity(s: &str) -> Color32 {
    match s {
        "blocker" => theme::RED,
        "major" => theme::YELLOW,
        "minor" => theme::ACCENT,
        _ => theme::DIM,
    }
}

fn verdict(r: &ReviewDto) -> (&'static str, Color32) {
    match r.draft.as_ref().map(|d| d.verdict.as_str()) {
        Some("approve") => ("approve", theme::GREEN),
        Some("request_changes") => ("changes", theme::RED),
        Some(_) => ("comment", theme::DIM),
        None => ("-", theme::DIM),
    }
}

/// `owner/name` → `name`.
fn short_repo(repo: &str) -> &str {
    repo.rsplit('/').next().unwrap_or(repo)
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain();
        let ctx = ui.ctx().clone();
        self.keys(&ctx);
        let frame = |fill| {
            egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(10, 6))
        };
        egui::Panel::top("status")
            .frame(frame(theme::PANEL))
            .show(ui, |ui| self.status_bar(ui));
        egui::Panel::top("toolbar")
            .frame(frame(theme::BG))
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("console")
            .resizable(true)
            .default_size(180.0)
            .frame(frame(theme::PANEL))
            .show(ui, |ui| self.console(ui));
        egui::Panel::left("projects")
            .resizable(true)
            .default_size(170.0)
            .frame(frame(theme::PANEL))
            .show(ui, |ui| self.sidebar(ui));
        if self.state.sel.is_some() {
            egui::Panel::right("inspector")
                .resizable(true)
                .default_size(380.0)
                .frame(frame(theme::PANEL))
                .show(ui, |ui| self.inspector(ui));
        }
        egui::CentralPanel::default()
            .frame(frame(theme::BG))
            .show(ui, |ui| match self.state.tab {
                Tab::Tasks => self.tasks(ui),
                Tab::Reviews => self.reviews(ui),
            });
        self.confirm(&ctx);
    }
}
