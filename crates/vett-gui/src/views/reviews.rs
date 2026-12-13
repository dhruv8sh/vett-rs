//! Review requests (PRs waiting for your review) and review runs (agent reviews and their
//! drafts).

use eframe::egui::{self, RichText, Ui};
use vett_api::{ReviewDto, ReviewRequestDto};
use vett_tui::views::reviews::{Pane, highlighted_run, visible_requests, visible_runs};

use super::{inspector, log, section};
use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind, Width, col};

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let reqs = visible_requests(&eng.app).len();
    let runs = visible_runs(&eng.app).len();
    inspector(ui, "reviews", |ui| match eng.app.reviews.focus {
        Pane::Runs => match highlighted_run(&eng.app).cloned() {
            Some(r) => run_inspector(ui, eng, &r),
            None => widgets::empty(ui, "\u{E16E}", "No run selected", "Pick a review run."),
        },
        Pane::Requests => {
            let list = visible_requests(&eng.app);
            let i = eng.app.reviews.requests.selected(list.len());
            match i.and_then(|i| list.get(i).map(|r| (*r).clone())) {
                Some(r) => request_inspector(ui, eng, &r),
                None => widgets::empty(
                    ui,
                    "\u{E16E}",
                    "No request selected",
                    "Pick a pull request.",
                ),
            }
        }
    });
    widgets::page_header(
        ui,
        "Reviews",
        &format!("{reqs} requests waiting · {runs} agent runs"),
        |_| {},
    );
    let h = ui.available_height();
    ui.allocate_ui(egui::vec2(ui.available_width(), h * 0.42), |ui| {
        requests(ui, eng);
    });
    ui.add_space(8.0);
    runs_table(ui, eng);
}

fn requests(ui: &mut Ui, eng: &mut Engine) {
    widgets::titled_card(
        ui,
        "Waiting for your review",
        |_| {},
        |ui| {
            let list: Vec<ReviewRequestDto> =
                visible_requests(&eng.app).into_iter().cloned().collect();
            if list.is_empty() {
                let what = if eng.app.data.review_requests.is_none() {
                    "requests"
                } else {
                    ""
                };
                if what.is_empty() {
                    widgets::empty(
                        ui,
                        "\u{E184}",
                        "Inbox zero",
                        "No pull request is waiting for you.",
                    );
                } else {
                    widgets::loading(ui, what);
                }
                return;
            }
            let sel = (eng.app.reviews.focus == Pane::Requests)
                .then(|| eng.app.reviews.requests.selected(list.len()))
                .flatten();
            let shown = super::filter_bar(
                ui,
                eng,
                "requests",
                &list,
                &[
                    super::menu("Repo", "repo"),
                    super::menu("Author", "author"),
                    super::menu("Checks", "ci"),
                    super::menu("Agent", "agent"),
                    super::menu("Label", "label"),
                ],
                &[("Recently updated", "updated"), ("Number", "number")],
            );
            let sel = super::position(&shown, sel);
            let cols = [
                col("PR", Width::Fixed(150.0)),
                col("TITLE", Width::Fill),
                col("AUTHOR", Width::Fixed(110.0)),
                col("CI", Width::Fixed(80.0)),
                col("AGENT", Width::Fixed(90.0)),
            ];
            let clicked = widgets::table(ui, "requests", &cols, shown.len(), sel, |ui, i, c| {
                let r = &list[shown[i]];
                match c {
                    0 => widgets::mono(ui, &format!("{}#{}", short(&r.repo), r.number)),
                    1 => {
                        if r.is_draft {
                            theme::pill(ui, "draft", theme::TEXT3);
                        }
                        widgets::clipped(ui, &r.title);
                    }
                    2 => widgets::dim(ui, &r.author),
                    3 => ci(ui, r.ci_status.as_ref()),
                    _ => match &r.review {
                        Some(v) => {
                            widgets::status(ui, &v.state);
                        }
                        None => widgets::dim(ui, "—"),
                    },
                }
            });
            if let Some((i, double)) = clicked {
                eng.app.reviews.focus = Pane::Requests;
                eng.app.reviews.requests.set_cursor(shown[i], list.len());
                if double {
                    eng.press('v');
                }
            }
        },
    );
}

fn runs_table(ui: &mut Ui, eng: &mut Engine) {
    widgets::titled_card(
        ui,
        "Agent review runs",
        |_| {},
        |ui| {
            let list: Vec<ReviewDto> = visible_runs(&eng.app).into_iter().cloned().collect();
            if list.is_empty() {
                if eng.app.data.reviews.is_none() {
                    widgets::loading(ui, "reviews");
                } else {
                    widgets::empty(
                        ui,
                        "\u{E16E}",
                        "No review runs",
                        "Start one from a request above.",
                    );
                }
                return;
            }
            let sel = (eng.app.reviews.focus == Pane::Runs)
                .then(|| eng.app.reviews.runs.selected(list.len()))
                .flatten();
            let shown = super::filter_bar(
                ui,
                eng,
                "runs",
                &list,
                &[
                    super::menu("State", "state"),
                    super::menu("Repo", "repo"),
                    super::menu("Verdict", "verdict"),
                    super::menu("Effort", "effort"),
                ],
                &[("Queued", "queued"), ("Cost", "cost"), ("State", "state")],
            );
            let sel = super::position(&shown, sel);
            let cols = [
                col("STATE", Width::Fixed(90.0)),
                col("PR", Width::Fixed(150.0)),
                col("TITLE", Width::Fill),
                col("VERDICT", Width::Fixed(90.0)),
                col("COST", Width::Fixed(64.0)),
                col("QUEUED", Width::Fixed(96.0)),
            ];
            let clicked = widgets::table(ui, "runs", &cols, shown.len(), sel, |ui, i, c| {
                let r = &list[shown[i]];
                match c {
                    0 => {
                        widgets::status(ui, &r.state);
                    }
                    1 => widgets::mono(ui, &format!("{}#{}", short(&r.repo), r.number)),
                    2 => widgets::clipped(ui, &r.title),
                    3 => verdict(ui, r),
                    4 => widgets::dim(ui, &r.cost_usd.map_or("—".into(), |c| format!("${c:.2}"))),
                    _ => widgets::dim(ui, &widgets::when(&r.queued_at)),
                }
            });
            if let Some((i, double)) = clicked {
                eng.app.reviews.focus = Pane::Runs;
                eng.app.reviews.runs.set_cursor(shown[i], list.len());
                if double {
                    eng.press_code(crossterm::event::KeyCode::Enter);
                }
            }
        },
    );
}

fn request_inspector(ui: &mut Ui, eng: &mut Engine, r: &ReviewRequestDto) {
    ui.label(theme::strong(&r.title).size(15.0));
    ui.hyperlink_to(format!("{}#{} \u{E5DE}", r.repo, r.number), &r.url);
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::action(ui, Kind::Primary, "Start review", "s") {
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
    });
    section(ui, "DETAILS");
    widgets::kv_text(ui, "author", &r.author);
    widgets::kv_mono(ui, "branch", &format!("{} → {}", r.head_ref, r.base_ref));
    widgets::kv_mono(ui, "head", &r.head_sha.chars().take(12).collect::<String>());
    widgets::kv_text(ui, "mergeable", &r.mergeable);
    widgets::kv_text(ui, "milestone", r.milestone.as_deref().unwrap_or("—"));
    widgets::kv(ui, "labels", |ui| {
        ui.horizontal_wrapped(|ui| {
            for l in &r.labels {
                theme::pill(ui, l, theme::TEXT2);
            }
        });
    });
    widgets::kv_text(ui, "updated", &widgets::when(&r.updated_at));
    if let Some(s) = &r.review_status {
        section(ui, "REVIEWS");
        widgets::kv(ui, "status", |ui| {
            widgets::status(ui, &s.status);
        });
        if !s.approved_by.is_empty() {
            widgets::kv_text(ui, "approved", &s.approved_by.join(", "));
        }
        if !s.changes_requested_by.is_empty() {
            widgets::kv_text(ui, "changes", &s.changes_requested_by.join(", "));
        }
    }
}

fn run_inspector(ui: &mut Ui, eng: &mut Engine, r: &ReviewDto) {
    ui.label(theme::strong(&r.title).size(15.0));
    ui.hyperlink_to(format!("{}#{} \u{E5DE}", r.repo, r.number), &r.url);
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if r.state == "drafted" {
            if widgets::action(ui, Kind::Primary, "Post to GitHub", "P") {
                eng.press('P');
            }
            if widgets::action(ui, Kind::Normal, "Edit draft", "enter") {
                eng.press_code(crossterm::event::KeyCode::Enter);
            }
        }
        if matches!(r.state.as_str(), "queued" | "running" | "drafted")
            && widgets::action(ui, Kind::Danger, "Cancel", "c")
        {
            eng.press('c');
        }
        if matches!(r.state.as_str(), "failed" | "cancelled")
            && widgets::action(ui, Kind::Normal, "Retry", "R")
        {
            eng.press('R');
        }
        if !matches!(r.state.as_str(), "queued" | "running")
            && widgets::action(ui, Kind::Ghost, "Delete", "D")
        {
            eng.press('D');
        }
    });
    section(ui, "RUN");
    widgets::kv(ui, "state", |ui| {
        widgets::status(ui, &r.state);
    });
    widgets::kv_mono(ui, "id", &r.short_id);
    widgets::kv_text(ui, "author", &r.author);
    widgets::kv_text(ui, "effort", &r.effort);
    widgets::kv_text(ui, "model", r.model.as_deref().unwrap_or("default"));
    widgets::kv_text(ui, "agents", &r.agents.to_string());
    widgets::kv_text(ui, "queued", &widgets::when(&r.queued_at));
    if let Some(f) = &r.finished_at {
        widgets::kv_text(ui, "finished", &widgets::when(f));
    }
    if let Some(c) = r.cost_usd {
        widgets::kv_text(ui, "cost", &format!("${c:.2}"));
    }
    if let Some(reason) = &r.reason {
        ui.add_space(4.0);
        ui.label(RichText::new(reason).color(theme::RED));
    }
    if let Some(d) = &r.draft {
        section(ui, &format!("DRAFT · {} COMMENTS", d.comments.len()));
        ui.horizontal(|ui| verdict(ui, r));
        ui.add(egui::Label::new(RichText::new(&d.summary).color(theme::TEXT)).wrap());
        for c in &d.comments {
            ui.add_space(6.0);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    theme::pill(ui, &c.severity, severity(&c.severity));
                    widgets::mono(ui, &format!("{}:{}", c.path, c.line));
                });
                ui.add(egui::Label::new(RichText::new(&c.body).color(theme::TEXT2)).wrap());
            });
        }
    }
    section(ui, "AGENT LOG");
    let open = eng.app.reviews.log_open;
    if widgets::button(ui, Kind::Ghost, if open { "Hide log" } else { "Show log" }).clicked() {
        eng.press('l');
    }
    if open && let Some(l) = &eng.app.reviews.log {
        log(ui, "review", &l.text, l.complete);
    }
}

fn verdict(ui: &mut Ui, r: &ReviewDto) {
    match r.draft.as_ref().map(|d| d.verdict.as_str()) {
        Some("approve") => {
            theme::pill(ui, "approve", theme::GREEN);
        }
        Some("request_changes") => {
            theme::pill(ui, "changes", theme::RED);
        }
        Some(v) => {
            theme::pill(ui, v, theme::TEXT2);
        }
        None => widgets::dim(ui, "—"),
    }
}

fn severity(s: &str) -> egui::Color32 {
    match s {
        "blocker" => theme::RED,
        "major" => theme::YELLOW,
        "minor" => theme::BLUE,
        _ => theme::TEXT3,
    }
}

pub(super) fn ci(ui: &mut Ui, ci: Option<&vett_api::CiStatusDto>) {
    match ci.and_then(|c| c.state.as_deref()) {
        Some(s) => {
            widgets::status(ui, s);
        }
        None => widgets::dim(ui, "—"),
    }
}

/// `owner/name` → `name`.
pub(super) fn short(repo: &str) -> &str {
    repo.rsplit('/').next().unwrap_or(repo)
}

impl crate::query::Row for ReviewRequestDto {
    fn values(&self, key: &str) -> Vec<String> {
        use crate::views::{one, opt};
        match key {
            "repo" => one(short(&self.repo)),
            "author" => one(&self.author),
            "ci" => opt(self.ci_status.as_ref().and_then(|c| c.state.as_deref())),
            "agent" => opt(self.review.as_ref().map(|r| r.state.as_str())),
            "label" => self.labels.clone(),
            "milestone" => opt(self.milestone.as_deref()),
            "is" => crate::views::is(&[
                ("draft", self.is_draft),
                ("ready", !self.is_draft),
                ("reviewed", self.review.is_some()),
            ]),
            "updated" => one(&self.updated_at),
            "number" => one(&self.number.to_string()),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} #{} {}",
            self.title, self.repo, self.number, self.author
        )
    }
}

impl crate::query::Row for ReviewDto {
    fn values(&self, key: &str) -> Vec<String> {
        use crate::views::{one, opt};
        match key {
            "state" | "is" => one(&self.state),
            "repo" => one(short(&self.repo)),
            "author" => one(&self.author),
            "verdict" => opt(self.draft.as_ref().map(|d| d.verdict.as_str())),
            "effort" => one(&self.effort),
            "model" => opt(self.model.as_deref()),
            "queued" => one(&self.queued_at),
            "cost" => self
                .cost_usd
                .map(|c| vec![format!("{c:.4}")])
                .unwrap_or_default(),
            "number" => one(&self.number.to_string()),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        format!(
            "{} {} #{} {}",
            self.title, self.repo, self.number, self.short_id
        )
    }
}
