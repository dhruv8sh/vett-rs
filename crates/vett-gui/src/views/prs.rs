//! Your open pull requests across projects.

use eframe::egui::Ui;
use vett_api::{ItemStateDto, PullRequestDto};
use vett_tui::views::prs::entries;

use super::reviews::{ci, short};
use super::{inspector, section};
use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind, Width, col};

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let list: Vec<PullRequestDto> = entries(&eng.app).into_iter().cloned().collect();
    let sel = eng.app.prs.sel.selected(list.len());
    inspector(ui, "prs", |ui| match sel.and_then(|i| list.get(i)) {
        Some(pr) => pr_inspector(ui, eng, pr),
        None => widgets::empty(
            ui,
            "\u{E282}",
            "No pull request selected",
            "Pick one from the list.",
        ),
    });
    widgets::page_header(
        ui,
        "Pull requests",
        &format!("{} open, yours", list.len()),
        |_| {},
    );
    let shown = super::filter_bar(
        ui,
        eng,
        "prs",
        &list,
        &[
            super::menu("Repo", "repo"),
            super::menu("Status", "status"),
            super::menu("Checks", "ci"),
            super::menu("Reviews", "review"),
            super::menu("Label", "label"),
            super::menu("Milestone", "milestone"),
        ],
        &[
            ("Recently updated", "updated"),
            ("Number", "number"),
            ("Title", "title"),
        ],
    );
    let tsel = super::position(&shown, sel);
    widgets::card(ui, |ui| {
        if list.is_empty() {
            if eng.app.data.my_prs.is_none() {
                widgets::loading(ui, "pull requests");
            } else {
                widgets::empty(
                    ui,
                    "\u{E282}",
                    "No open pull requests",
                    "Open one from a task.",
                );
            }
            return;
        }
        let cols = [
            col("PR", Width::Fixed(150.0)),
            col("TITLE", Width::Fill),
            col("STATUS", Width::Fixed(110.0)),
            col("CHECKS", Width::Fixed(90.0)),
            col("REVIEWS", Width::Fixed(110.0)),
            col("UPDATED", Width::Fixed(96.0)),
        ];
        let clicked = widgets::table(ui, "prs", &cols, shown.len(), tsel, |ui, i, c| {
            let pr = &list[shown[i]];
            match c {
                0 => widgets::mono(ui, &format!("{}#{}", short(&pr.repo), pr.number)),
                1 => {
                    if pr.draft {
                        theme::pill(ui, "draft", theme::TEXT3);
                    }
                    widgets::clipped(ui, &pr.title);
                }
                2 => match &pr.board_status {
                    Some(b) => {
                        theme::pill(ui, &b.name, theme::VIOLET);
                    }
                    None => widgets::dim(ui, "—"),
                },
                3 => {
                    if pr.mergeable.eq_ignore_ascii_case("conflicting") {
                        theme::pill(ui, "conflict", theme::RED);
                    } else {
                        ci(ui, pr.ci_status.as_ref());
                    }
                }
                4 => match &pr.review_status {
                    Some(r) => {
                        widgets::status(ui, &r.status);
                    }
                    None => widgets::dim(ui, "—"),
                },
                _ => widgets::dim(ui, &widgets::when(&pr.updated_at)),
            }
        });
        if let Some((i, double)) = clicked {
            eng.app.prs.sel.set_cursor(shown[i], list.len());
            if double {
                eng.press('v');
            }
        }
    });
}

fn pr_inspector(ui: &mut Ui, eng: &mut Engine, pr: &PullRequestDto) {
    ui.label(theme::strong(&pr.title).size(15.0));
    ui.hyperlink_to(format!("{}#{} \u{E5DE}", pr.repo, pr.number), &pr.url);
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::action(ui, Kind::Primary, "Launch / fix", "l") {
            eng.press('l');
        }
        if widgets::action(ui, Kind::Normal, "Review", "s") {
            eng.press('s');
        }
        if widgets::action(ui, Kind::Normal, "Status", "v") {
            eng.press('v');
        }
        if widgets::action(ui, Kind::Normal, "Milestone", "m") {
            eng.press('m');
        }
        if widgets::action(ui, Kind::Normal, "Labels", "L") {
            eng.press('L');
        }
        if widgets::action(ui, Kind::Ghost, "New issue", "I") {
            eng.press('I');
        }
    });
    section(ui, "DETAILS");
    widgets::kv(ui, "state", |ui| {
        let s = match pr.state {
            ItemStateDto::Open => "open",
            ItemStateDto::Closed => "closed",
            ItemStateDto::Merged => "merged",
        };
        widgets::status(ui, s);
    });
    widgets::kv_mono(ui, "branch", &format!("{} → {}", pr.head_ref, pr.base_ref));
    widgets::kv_text(ui, "mergeable", &pr.mergeable);
    widgets::kv_text(ui, "milestone", pr.milestone.as_deref().unwrap_or("—"));
    widgets::kv(ui, "labels", |ui| {
        ui.horizontal_wrapped(|ui| {
            for l in &pr.labels {
                theme::pill(ui, l, theme::TEXT2);
            }
        });
    });
    if let Some(n) = pr.unresolved_threads.filter(|n| *n > 0) {
        widgets::kv_text(ui, "threads", &format!("{n} unresolved"));
    }
    if let Some(c) = &pr.ci_status {
        section(ui, "CHECKS");
        widgets::kv_text(ui, "total", &c.total.to_string());
        widgets::kv_text(ui, "pending", &c.pending.to_string());
        for f in &c.failed {
            ui.label(eframe::egui::RichText::new(format!("✗ {}", f.name)).color(theme::RED));
        }
    }
}

impl crate::query::Row for PullRequestDto {
    fn values(&self, key: &str) -> Vec<String> {
        use super::{one, opt};
        match key {
            "repo" => one(short(&self.repo)),
            "status" => opt(self.board_status.as_ref().map(|b| b.name.as_str())),
            "ci" => opt(self.ci_status.as_ref().and_then(|c| c.state.as_deref())),
            "review" => opt(self.review_status.as_ref().map(|r| r.status.as_str())),
            "label" => self.labels.clone(),
            "milestone" => opt(self.milestone.as_deref()),
            "is" => super::is(&[
                ("draft", self.draft),
                ("ready", !self.draft),
                ("open", true),
                (
                    "conflicting",
                    self.mergeable.eq_ignore_ascii_case("conflicting"),
                ),
            ]),
            "updated" => one(&self.updated_at),
            "number" => one(&self.number.to_string()),
            "title" => one(&self.title),
            "head" | "branch" => one(&self.head_ref),
            "base" => one(&self.base_ref),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} #{} {}",
            self.title, self.repo, self.number, self.head_ref
        )
    }
}
