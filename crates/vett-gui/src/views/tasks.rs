//! Tasks: a branch and worktree each, with the agent sessions launched on them.

use eframe::egui::Ui;
use vett_api::TaskDto;
use vett_tui::views::tasks::visible;

use super::{inspector, section};
use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind, Width, col};

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let list: Vec<TaskDto> = visible(&eng.app).into_iter().cloned().collect();
    let sel = eng.app.tasks.sel.selected(list.len());
    inspector(ui, "tasks", |ui| match sel.and_then(|i| list.get(i)) {
        Some(t) => task_inspector(ui, eng, t),
        None => widgets::empty(
            ui,
            "\u{EADC}",
            "No task selected",
            "Pick one, or create a new task.",
        ),
    });
    widgets::page_header(ui, "Tasks", &format!("{} tasks", list.len()), |ui| {
        if widgets::action(ui, Kind::Primary, "\u{E3D4} New task", "n") {
            eng.press('n');
        }
    });
    let shown = super::filter_bar(
        ui,
        eng,
        "tasks",
        &list,
        &[
            super::menu("Status", "status"),
            super::menu("Priority", "priority"),
            super::menu("Project", "project"),
            super::menu("Kind", "kind"),
            super::menu("Owner", "owner"),
        ],
        &[
            ("Recently updated", "updated"),
            ("Created", "created"),
            ("Priority", "priority"),
            ("Name", "name"),
        ],
    );
    let tsel = super::position(&shown, sel);
    widgets::card(ui, |ui| {
        if list.is_empty() {
            if eng.app.data.tasks.is_none() {
                widgets::loading(ui, "tasks");
            } else {
                widgets::empty(ui, "\u{EADC}", "No tasks", "Create one with “New task”.");
            }
            return;
        }
        let cols = [
            col("STATUS", Width::Fixed(100.0)),
            col("PRIORITY", Width::Fixed(80.0)),
            col("NAME", Width::Fill),
            col("PROJECT", Width::Fixed(110.0)),
            col("PR", Width::Fixed(64.0)),
            col("UPDATED", Width::Fixed(96.0)),
        ];
        let clicked = widgets::table(ui, "tasks", &cols, shown.len(), tsel, |ui, i, c| {
            let t = &list[shown[i]];
            match c {
                0 => {
                    widgets::status(ui, &t.status);
                }
                1 => {
                    theme::pill(ui, &t.priority, widgets::priority_color(&t.priority));
                }
                2 => widgets::clipped(ui, &t.name),
                3 => widgets::dim(ui, &t.project),
                4 => widgets::mono(ui, &t.pr_number.map_or("—".into(), |n| format!("#{n}"))),
                _ => widgets::dim(ui, &widgets::when(&t.updated_at)),
            }
        });
        if let Some((i, double)) = clicked {
            eng.app.tasks.sel.set_cursor(shown[i], list.len());
            if double {
                eng.press('l');
            }
        }
    });
}

fn task_inspector(ui: &mut Ui, eng: &mut Engine, t: &TaskDto) {
    ui.label(theme::strong(&t.name).size(15.0));
    widgets::mono(ui, &t.branch);
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::action(ui, Kind::Primary, "\u{E3D0} Launch", "l") {
            eng.press('l');
        }
        if widgets::button(ui, Kind::Normal, "Terminal").clicked() {
            eng.effect(vett_tui::effect::Effect::OpenShell {
                path: t.worktree.clone(),
                project: t.project.clone(),
            });
        }
        if widgets::button(ui, Kind::Normal, "VS Code").clicked() {
            eng.effect(vett_tui::effect::Effect::OpenVscode {
                path: t.worktree.clone(),
                project: t.project.clone(),
            });
        }
        if widgets::action(ui, Kind::Normal, "Pull request", "p") {
            eng.press('p');
        }
        if widgets::action(ui, Kind::Danger, "Delete", "x") {
            eng.press('x');
        }
    });
    section(ui, "PRIORITY");
    ui.horizontal(|ui| {
        theme::pill(ui, &t.priority, widgets::priority_color(&t.priority));
        if widgets::action(ui, Kind::Ghost, "\u{E08E} raise", "+") {
            eng.press('+');
        }
        if widgets::action(ui, Kind::Ghost, "\u{E03E} lower", "-") {
            eng.press('-');
        }
    });
    section(ui, "DETAILS");
    widgets::kv(ui, "status", |ui| {
        widgets::status(ui, &t.status);
    });
    widgets::kv_text(ui, "project", &t.project);
    widgets::kv_text(ui, "kind", &t.kind);
    widgets::kv_text(ui, "owner", t.owner.as_deref().unwrap_or("—"));
    widgets::kv_mono(ui, "base", &t.base);
    widgets::kv_mono(ui, "worktree", &t.worktree);
    if let Some(n) = t.pr_number {
        widgets::kv(ui, "pr", |ui| {
            if t.repo.is_empty() {
                widgets::mono(ui, &format!("#{n}"));
            } else {
                ui.hyperlink_to(
                    format!("#{n} \u{E5DE}"),
                    format!("https://github.com/{}/pull/{n}", t.repo),
                );
            }
        });
    }
    if let Some(n) = t.issue {
        widgets::kv_text(ui, "issue", &format!("#{n}"));
    }
    if !t.owned_paths.is_empty() {
        widgets::kv_mono(ui, "owns", &t.owned_paths.join("\n"));
    }
    widgets::kv_text(ui, "created", &widgets::when(&t.created_at));
    widgets::kv_text(ui, "updated", &widgets::when(&t.updated_at));
}

impl crate::query::Row for TaskDto {
    fn values(&self, key: &str) -> Vec<String> {
        use super::{one, opt};
        match key {
            "status" | "is" => one(&self.status),
            "priority" => one(&self.priority),
            "project" => one(&self.project),
            "kind" => one(&self.kind),
            "owner" => opt(self.owner.as_deref()),
            "updated" => one(&self.updated_at),
            "created" => one(&self.created_at),
            "name" => one(&self.name),
            "pr" => self
                .pr_number
                .map(|n| vec![n.to_string()])
                .unwrap_or_default(),
            "has" => super::is(&[
                ("pr", self.pr_number.is_some()),
                ("issue", self.issue.is_some()),
            ]),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.name, self.branch, self.project)
    }
}
