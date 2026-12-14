//! Builds the daemon queued and ran (`vett build`), with the selected one's log.

use eframe::egui::{RichText, Ui};
use vett_api::BuildDto;
use vett_tui::views::builds::ordered;

use super::{inspector, log, section};
use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind, Width, col};

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let list: Vec<BuildDto> = ordered(&eng.app).into_iter().cloned().collect();
    let running = list.iter().filter(|b| b.state == "running").count();
    let sel = eng.app.builds.sel.selected(list.len());
    inspector(ui, "builds", |ui| match sel.and_then(|i| list.get(i)) {
        Some(b) => build_inspector(ui, eng, b),
        None => widgets::empty(
            ui,
            "\u{E80E}",
            "No build selected",
            "Pick one from the list.",
        ),
    });
    widgets::page_header(
        ui,
        "Builds",
        &format!("{running} running · {} listed", list.len()),
        |_| {},
    );
    let shown = super::filter_bar(
        ui,
        eng,
        "builds",
        &list,
        &[
            super::menu("State", "state"),
            super::menu("Project", "project"),
            super::menu("Where", "where"),
            super::menu("By", "by"),
        ],
        &[
            ("Queued", "queued"),
            ("State", "state"),
            ("Project", "project"),
        ],
    );
    let tsel = super::position(&shown, sel);
    widgets::card(ui, |ui| {
        if list.is_empty() {
            if eng.app.data.builds.is_none() {
                widgets::loading(ui, "builds");
            } else {
                widgets::empty(
                    ui,
                    "\u{E80E}",
                    "No builds",
                    "Builds run with `justrust` show up here.",
                );
            }
            return;
        }
        let cols = [
            col("STATE", Width::Fixed(90.0)),
            col("ID", Width::Fixed(80.0)),
            col("COMMAND", Width::Fill),
            col("PROJECT", Width::Fixed(120.0)),
            col("WHERE", Width::Fixed(90.0)),
            col("QUEUED", Width::Fixed(96.0)),
        ];
        let clicked = widgets::table(ui, "builds", &cols, shown.len(), tsel, |ui, i, c| {
            let b = &list[shown[i]];
            match c {
                0 => {
                    widgets::status(ui, &b.state);
                }
                1 => widgets::mono(ui, &b.short_id),
                2 => {
                    ui.add(
                        eframe::egui::Label::new(
                            RichText::new(&b.command).monospace().color(theme::TEXT),
                        )
                        .truncate(),
                    );
                }
                3 => widgets::dim(ui, b.project.as_deref().unwrap_or("—")),
                4 => widgets::dim(ui, &b.ran_on),
                _ => widgets::dim(ui, &widgets::when(&b.queued_at)),
            }
        });
        if let Some((i, _)) = clicked {
            eng.app.builds.sel.set_cursor(shown[i], list.len());
        }
    });
}

fn build_inspector(ui: &mut Ui, eng: &mut Engine, b: &BuildDto) {
    ui.label(
        RichText::new(&b.command)
            .monospace()
            .size(13.0)
            .color(theme::TEXT),
    );
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if matches!(b.state.as_str(), "queued" | "running")
            && widgets::action(ui, Kind::Danger, "Cancel", "c")
        {
            eng.press('c');
        }
        if widgets::action(ui, Kind::Normal, "Run again", "R") {
            eng.press('R');
        }
        if widgets::action(ui, Kind::Ghost, "Fetch files", "f") {
            eng.press('f');
        }
    });
    section(ui, "BUILD");
    widgets::kv(ui, "state", |ui| {
        widgets::status(ui, &b.state);
    });
    widgets::kv_mono(ui, "id", &b.short_id);
    widgets::kv_text(ui, "project", b.project.as_deref().unwrap_or("—"));
    widgets::kv_text(ui, "task", b.task.as_deref().unwrap_or("—"));
    widgets::kv_mono(ui, "cwd", &b.cwd);
    widgets::kv_text(ui, "ran on", &b.ran_on);
    widgets::kv_text(ui, "by", &b.requested_by);
    widgets::kv_text(ui, "queued", &widgets::when(&b.queued_at));
    if let Some(f) = &b.finished_at {
        widgets::kv_text(ui, "finished", &widgets::when(f));
    }
    if let Some(code) = b.exit_code {
        widgets::kv(ui, "exit", |ui| {
            theme::pill(
                ui,
                &code.to_string(),
                if code == 0 { theme::GREEN } else { theme::RED },
            );
        });
    }
    if let Some(w) = &b.waiting {
        widgets::kv_text(ui, "waiting", w);
    }
    if let Some(r) = &b.reason {
        ui.label(RichText::new(r).color(theme::RED));
    }
    section(ui, "LOG");
    match eng.app.builds.log.as_ref().filter(|l| l.id == b.id) {
        Some(l) => log(ui, "build", &l.text, l.complete),
        None => widgets::dim(ui, "loading…"),
    }
}

impl crate::query::Row for BuildDto {
    fn values(&self, key: &str) -> Vec<String> {
        use super::{one, opt};
        match key {
            "state" | "is" => one(&self.state),
            "project" => opt(self.project.as_deref()),
            "where" => one(&self.ran_on),
            "by" => one(&self.requested_by),
            "task" => opt(self.task.as_deref()),
            "queued" => one(&self.queued_at),
            "exit" => self
                .exit_code
                .map(|c| vec![c.to_string()])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!("{} {} {}", self.command, self.short_id, self.cwd)
    }
}
