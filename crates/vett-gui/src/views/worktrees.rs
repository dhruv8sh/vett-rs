//! Every worktree of every project, the agents running in them, and removal suggestions.

use eframe::egui::{RichText, Ui};
use vett_api::WorktreeRowDto;
use vett_tui::views::worktrees::visible;

use super::{inspector, section};
use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind, Width, col};

#[allow(clippy::too_many_lines)] // header actions, filter bar, table
pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let list: Vec<WorktreeRowDto> = visible(&eng.app).into_iter().cloned().collect();
    let agents: usize = list
        .iter()
        .map(|w| w.agents.as_ref().map_or(0, Vec::len))
        .sum();
    let sel = eng.app.worktrees.sel.selected(list.len());
    inspector(ui, "worktrees", |ui| match sel.and_then(|i| list.get(i)) {
        Some(w) => wt_inspector(ui, eng, w),
        None => widgets::empty(
            ui,
            "\u{E278}",
            "No worktree selected",
            "Pick one from the list.",
        ),
    });
    widgets::page_header(
        ui,
        "Worktrees",
        &format!("{} worktrees · {agents} agents running", list.len()),
        |ui| {
            if widgets::action(ui, Kind::Normal, "Suggest removals", "S") {
                eng.press('S');
            }
            if widgets::action(ui, Kind::Normal, "Prune idle", "P") {
                eng.press('P');
            }
            let idle = eng.app.worktrees.idle_only;
            if widgets::action(
                ui,
                if idle { Kind::Primary } else { Kind::Ghost },
                "Idle only",
                "i",
            ) {
                eng.press('i');
            }
        },
    );
    let shown = super::filter_bar(
        ui,
        eng,
        "worktrees",
        &list,
        &[
            super::menu("Project", "project"),
            super::menu("State", "is"),
            super::menu("Kind", "kind"),
            super::menu("Suggestion", "suggestion"),
        ],
        &[
            ("Branch", "branch"),
            ("Project", "project"),
            ("Agents", "agents"),
        ],
    );
    let tsel = super::position(&shown, sel);
    widgets::card(ui, |ui| {
        if list.is_empty() {
            if eng.app.data.worktrees.is_none() {
                widgets::loading(ui, "worktrees");
            } else {
                widgets::empty(ui, "\u{E278}", "No worktrees", "Tasks create them.");
            }
            return;
        }
        let cols = [
            col("BRANCH", Width::Fill),
            col("PROJECT", Width::Fixed(110.0)),
            col("STATE", Width::Fixed(130.0)),
            col("AGENTS", Width::Fixed(70.0)),
            col("PR", Width::Fixed(70.0)),
            col("SUGGESTION", Width::Fixed(110.0)),
        ];
        let clicked = widgets::table(ui, "worktrees", &cols, shown.len(), tsel, |ui, i, c| {
            let w = &list[shown[i]];
            match c {
                0 => {
                    let b = w.branch.as_deref().unwrap_or(if w.detached {
                        "(detached)"
                    } else {
                        "—"
                    });
                    ui.add(
                        eframe::egui::Label::new(RichText::new(b).monospace().color(theme::TEXT))
                            .truncate(),
                    );
                }
                1 => widgets::dim(ui, &w.project),
                2 => state(ui, w),
                3 => match w.agents.as_ref().map_or(0, Vec::len) {
                    0 => widgets::dim(ui, "—"),
                    n => {
                        theme::pill(ui, &format!("{n} live"), theme::GREEN);
                    }
                },
                4 => widgets::mono(ui, &w.pr_number.map_or("—".into(), |n| format!("#{n}"))),
                _ => match &w.suggestion {
                    Some(s) => {
                        theme::pill(ui, s, theme::YELLOW);
                    }
                    None => widgets::dim(ui, ""),
                },
            }
        });
        if let Some((i, double)) = clicked {
            eng.app.worktrees.sel.set_cursor(shown[i], list.len());
            if double {
                eng.press('t');
            }
        }
    });
}

fn state(ui: &mut Ui, w: &WorktreeRowDto) {
    ui.horizontal(|ui| {
        if w.missing {
            theme::pill(ui, "missing", theme::RED);
        } else {
            match w.dirty {
                Some(true) => {
                    theme::pill(ui, "changes", theme::YELLOW);
                }
                Some(false) => {
                    theme::pill(ui, "clean", theme::GREEN);
                }
                None => widgets::dim(ui, "…"),
            }
        }
        if let Some(n) = w.unpushed.filter(|n| *n > 0) {
            theme::pill(ui, &format!("↑{n}"), theme::BLUE);
        }
    });
}

fn wt_inspector(ui: &mut Ui, eng: &mut Engine, w: &WorktreeRowDto) {
    ui.label(theme::strong(w.branch.as_deref().unwrap_or("(detached)")).size(15.0));
    widgets::mono(ui, &w.path);
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::action(ui, Kind::Primary, "\u{E3D0} Launch", "l") {
            eng.press('l');
        }
        if widgets::action(ui, Kind::Normal, "Terminal", "t") {
            eng.press('t');
        }
        if widgets::button(ui, Kind::Normal, "VS Code").clicked() {
            eng.effect(vett_tui::effect::Effect::OpenVscode {
                path: w.path.clone(),
                project: w.project.clone(),
            });
        }
        if widgets::action(ui, Kind::Danger, "Remove", "x") {
            eng.press('x');
        }
    });
    section(ui, "WORKTREE");
    widgets::kv_text(ui, "project", &w.project);
    widgets::kv_text(ui, "kind", &w.kind);
    widgets::kv_mono(ui, "head", &w.head.chars().take(12).collect::<String>());
    widgets::kv_text(ui, "task", w.task.as_deref().unwrap_or("—"));
    if let Some(s) = &w.task_status {
        widgets::kv(ui, "task state", |ui| {
            widgets::status(ui, s);
        });
    }
    if let Some(s) = &w.pr_state {
        widgets::kv_text(
            ui,
            "pr",
            &format!("#{} {s}", w.pr_number.unwrap_or_default()),
        );
    }
    if let (Some(s), Some(r)) = (&w.suggestion, &w.suggestion_reason) {
        section(ui, "SUGGESTION");
        theme::pill(ui, s, theme::YELLOW);
        ui.label(RichText::new(r).color(theme::TEXT2));
    }
    if let Some(agents) = w.agents.as_ref().filter(|a| !a.is_empty()) {
        section(ui, "AGENTS");
        for a in agents {
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::pill(ui, &a.launcher, theme::GREEN);
                    widgets::mono(ui, &format!("pid {}", a.pid));
                });
                widgets::dim(ui, &format!("since {}", widgets::when(&a.started)));
                if let Some(s) = &a.status {
                    widgets::dim(ui, s);
                }
            });
        }
    }
}

impl crate::query::Row for WorktreeRowDto {
    fn values(&self, key: &str) -> Vec<String> {
        use super::{one, opt};
        let agents = self.agents.as_ref().map_or(0, Vec::len);
        match key {
            "project" => one(&self.project),
            "kind" => one(&self.kind),
            "is" | "state" => super::is(&[
                ("missing", self.missing),
                ("dirty", self.dirty == Some(true)),
                ("clean", self.dirty == Some(false)),
                ("detached", self.detached),
                ("active", agents > 0),
                ("idle", agents == 0),
                ("unpushed", self.unpushed.is_some_and(|n| n > 0)),
            ]),
            "suggestion" => opt(self.suggestion.as_deref()),
            "task" => opt(self.task.as_deref()),
            "branch" => opt(self.branch.as_deref()),
            "agents" => one(&agents.to_string()),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} {}",
            self.branch.as_deref().unwrap_or(""),
            self.path,
            self.project
        )
    }
}
