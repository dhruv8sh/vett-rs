//! Milestones of every project, with progress, and GitHub Projects views.

use eframe::egui::{RichText, Ui};
use vett_api::{MilestoneDto, MilestoneStateDto};
use vett_tui::views::milestones::{ListRow, list_rows};

use super::{inspector, section};
use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind, Width, col};

/// One row as owned data, so the list can be drawn while the app changes.
enum Row {
    Milestone(MilestoneDto),
    Heading(String, Option<String>),
    View(String, String),
}

fn owned_rows(app: &vett_tui::app::App) -> Vec<Row> {
    list_rows(app)
        .into_iter()
        .map(|r| match r {
            ListRow::Milestone(m) => Row::Milestone(m.clone()),
            ListRow::Heading { title, warning } => Row::Heading(title.to_string(), warning),
            ListRow::View { board, view } => Row::View(board.repo.clone(), view.name.clone()),
        })
        .collect()
}

#[allow(clippy::too_many_lines)] // one table of three row kinds and its inspector
pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let rows = owned_rows(&eng.app);
    let open = rows
        .iter()
        .filter(|r| matches!(r, Row::Milestone(m) if m.state == MilestoneStateDto::Open))
        .count();
    let browsing = eng.app.milestones.open.is_some() || eng.app.milestones.view.is_some();
    let sel = eng.app.milestones.sel.selected(rows.len());
    inspector(ui, "milestones", |ui| match sel.and_then(|i| rows.get(i)) {
        Some(Row::Milestone(m)) => milestone_inspector(ui, eng, m),
        Some(Row::View(repo, name)) => {
            ui.label(theme::strong(name).size(15.0));
            widgets::dim(ui, repo);
            ui.add_space(8.0);
            if widgets::action(ui, Kind::Primary, "Open view", "enter") {
                eng.press_code(crossterm::event::KeyCode::Enter);
            }
        }
        _ => widgets::empty(
            ui,
            "\u{E622}",
            "No milestone selected",
            "Pick one from the list.",
        ),
    });
    widgets::page_header(ui, "Milestones", &format!("{open} open"), |ui| {
        if browsing && widgets::action(ui, Kind::Normal, "\u{E058} Back", "esc") {
            eng.press_code(crossterm::event::KeyCode::Esc);
        }
        if widgets::action(ui, Kind::Primary, "\u{E3D4} New milestone", "n") {
            eng.press('n');
        }
    });
    let facets = super::unrefined(eng, "milestones", owned_rows);
    super::filter_bar(
        ui,
        eng,
        "milestones",
        &facets,
        &[super::menu("Repo", "repo"), super::menu("State", "is")],
        &[
            ("Due date", "due"),
            ("Progress", "progress"),
            ("Open issues", "open"),
            ("Title", "title"),
        ],
    );
    widgets::card(ui, |ui| {
        if rows.is_empty() {
            if eng.app.data.milestones.is_none() {
                widgets::loading(ui, "milestones");
            } else {
                widgets::empty(
                    ui,
                    "\u{E622}",
                    "No milestones",
                    "Create one with “New milestone”.",
                );
            }
            return;
        }
        let cols = [
            col("MILESTONE", Width::Fill),
            col("REPO", Width::Fixed(170.0)),
            col("PROGRESS", Width::Fixed(170.0)),
            col("DUE", Width::Fixed(96.0)),
        ];
        let clicked =
            widgets::table(
                ui,
                "milestones",
                &cols,
                rows.len(),
                sel,
                |ui, i, c| match &rows[i] {
                    Row::Milestone(m) => match c {
                        0 => {
                            if m.state == MilestoneStateDto::Closed {
                                theme::pill(ui, "closed", theme::TEXT3);
                            }
                            if let Some(n) = m.open_high_priority.filter(|n| *n > 0) {
                                theme::pill(ui, &format!("{n} high"), theme::YELLOW);
                            }
                            widgets::clipped(ui, &m.title);
                        }
                        1 => widgets::dim(ui, &m.repo),
                        2 => {
                            ui.vertical(|ui| {
                                ui.add_space(4.0);
                                widgets::progress(
                                    ui,
                                    f32::from(m.percent_complete) / 100.0,
                                    theme::GREEN,
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{}/{} closed",
                                        m.closed_issues,
                                        m.open_issues + m.closed_issues
                                    ))
                                    .small()
                                    .color(theme::TEXT3),
                                );
                            });
                        }
                        _ => {
                            widgets::dim(
                                ui,
                                &m.due_on.as_deref().map_or("—".into(), widgets::when),
                            );
                        }
                    },
                    Row::Heading(t, w) => {
                        if c == 0 {
                            theme::section(ui, &t.to_uppercase());
                            if let Some(w) = w {
                                ui.label(RichText::new(w).small().color(theme::YELLOW));
                            }
                        }
                    }
                    Row::View(repo, name) => match c {
                        0 => {
                            theme::pill(ui, "view", theme::VIOLET);
                            widgets::clipped(ui, name);
                        }
                        1 => widgets::dim(ui, repo),
                        _ => {}
                    },
                },
            );
        if let Some((i, double)) = clicked {
            eng.app.milestones.sel.set_cursor(i, rows.len());
            if double {
                eng.press_code(crossterm::event::KeyCode::Enter);
            }
        }
    });
}

fn milestone_inspector(ui: &mut Ui, eng: &mut Engine, m: &MilestoneDto) {
    ui.label(theme::strong(&m.title).size(15.0));
    ui.hyperlink_to(format!("{} \u{E5DE}", m.repo), &m.url);
    ui.add_space(6.0);
    widgets::progress(ui, f32::from(m.percent_complete) / 100.0, theme::GREEN);
    ui.label(
        RichText::new(format!(
            "{}% · {} open · {} closed",
            m.percent_complete, m.open_issues, m.closed_issues
        ))
        .color(theme::TEXT3),
    );
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::action(ui, Kind::Primary, "Items", "enter") {
            eng.press_code(crossterm::event::KeyCode::Enter);
        }
        if widgets::action(ui, Kind::Normal, "Edit", "e") {
            eng.press('e');
        }
        if widgets::action(ui, Kind::Normal, "New issue", "I") {
            eng.press('I');
        }
        if widgets::action(ui, Kind::Normal, "Roll items", "R") {
            eng.press('R');
        }
        if widgets::action(ui, Kind::Danger, "Close", "x") {
            eng.press('x');
        }
    });
    section(ui, "DETAILS");
    widgets::kv_text(
        ui,
        "due",
        m.due_on
            .as_deref()
            .map_or("—".into(), widgets::when)
            .as_str(),
    );
    widgets::kv_text(ui, "number", &format!("#{}", m.number));
    if !m.description.is_empty() {
        section(ui, "DESCRIPTION");
        widgets::md(ui, &m.description);
    }
}

impl crate::query::Row for Row {
    fn values(&self, key: &str) -> Vec<String> {
        let Row::Milestone(m) = self else {
            return Vec::new();
        };
        let open = m.state == MilestoneStateDto::Open;
        match key {
            "repo" => super::one(&m.repo),
            "is" | "state" => super::one(if open { "open" } else { "closed" }),
            "due" => super::opt(m.due_on.as_deref()),
            "progress" => super::one(&m.percent_complete.to_string()),
            "open" => super::one(&m.open_issues.to_string()),
            "title" => super::one(&m.title),
            _ => Vec::new(),
        }
    }

    fn text(&self) -> String {
        match self {
            Row::Milestone(m) => format!("{} {} {}", m.title, m.repo, m.description),
            Row::Heading(t, _) => t.clone(),
            Row::View(r, n) => format!("{r} {n}"),
        }
    }
}
