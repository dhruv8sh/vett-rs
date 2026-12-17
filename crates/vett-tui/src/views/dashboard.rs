//! Dashboard: daemon summary, running and queued builds, review runs by state, and the most
//! recent daemon events.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Wrap};
use vett_api::{EventDto, ProjectDto, ReviewDto};

use crate::app::{Action, App};
use crate::effect::Effect;
use crate::fmt;
use crate::msg::Resource;
use crate::views::builds;
use crate::views::dashboard_cards;
use crate::views::new_task::NewTaskForm;
use crate::widgets::{ConfirmDialog, ListSelection, Nav, PaneId, SelectableTable, TableRow};

pub const SHOWN: &[Resource] = &[Resource::Status, Resource::Builds, Resource::Reviews];
pub const KEYS: &[(&str, &str)] = &[
    ("j/k ↑/↓", "move in the Projects list"),
    ("enter", "inspect the highlighted repo and its actions"),
    ("space", "focus / unfocus the highlighted repo"),
    ("a", "toggle all repos"),
    ("c", "clear focus (show all repos)"),
    ("] / [", "step through the custom tab and bug report cards"),
    ("enter", "on a card: open that tab or bug report"),
];

#[derive(Debug, Default)]
pub struct DashboardState {
    pub sel: ListSelection,
    /// Focused entry among the custom-tab and bug-report cards (`None` = Projects list).
    pub card: Option<usize>,
}

pub fn sorted_projects(app: &App) -> Vec<&ProjectDto> {
    let mut list: Vec<&ProjectDto> = app.data.projects.as_deref().unwrap_or(&[]).iter().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

pub fn projects_len(app: &App) -> usize {
    sorted_projects(app).len()
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = sorted_projects(app)
        .into_iter()
        .map(|p| p.id.clone())
        .collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.dashboard.sel.follow(&refs);
    app.dashboard
        .sel
        .set_checked(app.focused_projects.iter().cloned());
}

pub fn remember(app: &mut App) {
    let projects = sorted_projects(app);
    let key = app
        .dashboard
        .sel
        .selected(projects.len())
        .map(|i| projects[i].id.clone());
    app.dashboard.sel.remember(key.as_deref());
}

pub fn nav(app: &mut App, nav: Nav) {
    if app.dashboard.card.is_some() {
        dashboard_cards::nav(app, nav);
        return;
    }
    let len = projects_len(app);
    app.dashboard.sel.nav(nav, len);
}

pub(crate) fn toggle_project_focus(app: &mut App, id: &str) -> Vec<Effect> {
    let mut next = app.focused_projects.clone();
    if let Some(pos) = next.iter().position(|x| x == id) {
        next.remove(pos);
    } else {
        next.push(id.to_string());
    }
    app.set_focused_projects(next)
}

fn inspect_project(app: &mut App) {
    let projects = sorted_projects(app);
    let Some(i) = app.dashboard.sel.selected(projects.len()) else {
        app.info("no projects registered");
        return;
    };
    let p = projects[i].clone();
    let focused = app.focused_projects.iter().any(|id| id == &p.id);
    let focus_state = if focused {
        "focused"
    } else if app.focused_projects.is_empty() {
        "all shown"
    } else {
        "hidden by focus"
    };
    let dialog = ConfirmDialog::new(
        format!("Project: {}", p.name),
        vec![
            format!("repo     {}", p.repo),
            format!("root     {}", p.root),
            format!("branch   {}", p.default_branch),
            format!("focus    {focus_state}"),
        ],
    )
    .with_key('f', if focused { "unfocus" } else { "focus" })
    .with_extra('t', "terminal")
    .with_extra('c', "vscode")
    .with_extra('n', "new task")
    .with_esc("close");
    let extras = vec![
        (
            't',
            Action::OpenShell {
                path: p.root.clone(),
                project: p.name.clone(),
            },
        ),
        (
            'c',
            Action::OpenVscode {
                path: p.root.clone(),
                project: p.name.clone(),
            },
        ),
        (
            'n',
            Action::OpenNewTask(Box::new(NewTaskForm::new(String::new(), p.name.clone()))),
        ),
    ];
    app.confirm_with(dialog, Action::ToggleProjectFocus(p.id.clone()), extras);
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if let Some(fx) = dashboard_cards::on_key(app, key) {
        return Some(fx);
    }
    if key.code == KeyCode::Enter {
        inspect_project(app);
        return Some(Vec::new());
    }
    let projects = sorted_projects(app);
    match key.code {
        KeyCode::Char(' ') => {
            let Some(i) = app.dashboard.sel.selected(projects.len()) else {
                app.info("no projects registered");
                return Some(Vec::new());
            };
            let id = projects[i].id.clone();
            Some(toggle_project_focus(app, &id))
        }
        KeyCode::Char('c') if !app.focused_projects.is_empty() => {
            Some(app.set_focused_projects(Vec::new()))
        }
        KeyCode::Char('a') if !projects.is_empty() => {
            let all_focused = projects
                .iter()
                .all(|p| app.focused_projects.iter().any(|id| id == &p.id));
            let next = if all_focused {
                Vec::new()
            } else {
                projects.iter().map(|p| p.id.clone()).collect()
            };
            Some(app.set_focused_projects(next))
        }
        _ => None,
    }
}

/// Events listed on the dashboard.
pub const EVENTS_SHOWN: usize = 20;
/// Review runs listed per state.
const PER_STATE: usize = 3;
/// States shown, in order (finished ones last).
const REVIEW_GROUPS: &[&str] = &["running", "queued", "drafted", "failed", "posted"];

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let cards_h = dashboard_cards::height(app, area.height);
    let [summary, cards, top, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(cards_h),
        Constraint::Fill(1),
        Constraint::Fill(1),
    ])
    .areas(area);
    frame.render_widget(Paragraph::new(summary_line(app)), summary);
    if cards_h > 0 {
        dashboard_cards::draw(app, frame, cards);
    }
    let [left, right] = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(top);
    draw_builds(app, frame, left);
    draw_reviews(app, frame, right);
    let proj_w = (area.width / 5).clamp(22, 34);
    let [projs, costs, events] = Layout::horizontal([
        Constraint::Length(proj_w),
        Constraint::Length(44),
        Constraint::Fill(1),
    ])
    .areas(bottom);
    draw_projects(app, frame, projs);
    draw_costs(app, frame, costs);
    draw_events(app, frame, events);
}

fn draw_projects(app: &App, frame: &mut Frame, area: Rect) {
    let projects = sorted_projects(app);
    let len = projects.len();
    let title = if app.is_focused() {
        format!(
            " Projects ({}/{len} focused · c all) ",
            app.focused_projects.len()
        )
    } else {
        format!(" Projects ({len}) · space focus ")
    };
    let rows = projects
        .into_iter()
        .map(|p| {
            let label = if p.repo.is_empty() {
                format!("{} (local)", p.name)
            } else {
                p.repo.clone()
            };
            TableRow::new(p.id.clone(), [Cell::from(label)])
        })
        .collect();
    SelectableTable::new(title, &["repo / project"], vec![Constraint::Fill(1)], rows)
        .cursor(app.dashboard.sel.selected(len))
        .checkboxes(&app.dashboard.sel)
        .record(&app.hits, PaneId::Projects, 0)
        .empty(if app.data.projects.is_none() {
            "loading…"
        } else {
            "no projects registered"
        })
        .render(frame, area);
}

/// `▁▂▃▄▅▆▇█`: each day's cost against the largest.
fn sparkline(days: &[vett_api::CostDayDto]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let max = days.iter().map(|d| d.cost_usd).fold(0.0_f64, f64::max);
    days.iter()
        .map(|d| {
            if max <= 0.0 || d.cost_usd <= 0.0 {
                BARS[0]
            } else {
                // 0..=7 by construction.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let i = ((d.cost_usd / max) * 7.0).round() as usize;
                BARS[i.min(7)]
            }
        })
        .collect()
}

fn draw_costs(app: &App, frame: &mut Frame, area: Rect) {
    let lines: Vec<Line> = match &app.data.costs {
        None => vec![Line::from("loading…".dim())],
        Some(c) => {
            let mut lines = vec![Line::from(vec![
                Span::from("today ").dim(),
                Span::from(format!("${:.2}", c.today_total.cost_usd)).bold(),
                Span::from("  7d ").dim(),
                Span::from(format!("${:.2}", c.week_total.cost_usd)).bold(),
                Span::from(format!("  {}", sparkline(&c.daily))),
            ])];
            if let Some(cap) = c.cap.cap_usd {
                let text = format!("cap ${cap:.2} ({}): {}", c.cap.scope, c.cap.level);
                lines.push(match c.cap.level.as_str() {
                    "reached" => Line::from(text.red().bold()),
                    "warn" => Line::from(text.yellow()),
                    _ => Line::from(text.dim()),
                });
            }
            for week in &c.week {
                let today = c
                    .today
                    .iter()
                    .find(|t| t.key == week.key)
                    .map_or(0.0, |t| t.cost_usd);
                lines.push(Line::from(format!(
                    "{:<10} today ${today:>7.2}  7d ${:>7.2}",
                    week.key, week.cost_usd
                )));
            }
            lines.push(Line::from("launched sessions are not tracked".dim()));
            lines
        }
    };
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(ratatui::widgets::Wrap { trim: true })
            .block(Block::bordered().title(" Agent cost ")),
        area,
    );
}

fn summary_line(app: &App) -> Line<'static> {
    let Some(s) = &app.data.status else {
        return Line::from("daemon: loading…".dim());
    };
    let (projects, builds_running, builds_queued, reviews_running, reviews_queued, reviews_drafted) =
        if app.is_focused() {
            let (queue, _) = builds::split(&app.data);
            let b_run = queue
                .iter()
                .filter(|b| {
                    app.matches_project_name(crate::app::ViewId::Dashboard, b.project.as_deref())
                        && b.state == "running"
                })
                .count();
            let b_que = queue
                .iter()
                .filter(|b| {
                    app.matches_project_name(crate::app::ViewId::Dashboard, b.project.as_deref())
                        && b.state == "queued"
                })
                .count();
            let runs = app.data.reviews.as_deref().unwrap_or(&[]);
            let r_run = runs
                .iter()
                .filter(|r| {
                    app.matches_project_id(crate::app::ViewId::Dashboard, &r.project_id)
                        && r.state == "running"
                })
                .count();
            let r_que = runs
                .iter()
                .filter(|r| {
                    app.matches_project_id(crate::app::ViewId::Dashboard, &r.project_id)
                        && r.state == "queued"
                })
                .count();
            let r_dra = runs
                .iter()
                .filter(|r| {
                    app.matches_project_id(crate::app::ViewId::Dashboard, &r.project_id)
                        && r.state == "drafted"
                })
                .count();
            (
                app.focused_projects.len(),
                b_run,
                b_que,
                r_run,
                r_que,
                r_dra,
            )
        } else {
            (
                s.projects,
                s.builds_running,
                s.builds_queued,
                s.reviews_running,
                s.reviews_queued,
                s.reviews_drafted,
            )
        };
    let mut spans = vec![
        Span::from(format!(" vett {} ", s.version)).bold(),
        Span::from(format!(
            "· up {} · {} project{} · builds {} running, {} queued · reviews {} running, {} queued, {} drafted",
            uptime(s.uptime_secs),
            projects,
            if projects == 1 { "" } else { "s" },
            builds_running,
            builds_queued,
            reviews_running,
            reviews_queued,
            reviews_drafted,
        )),
    ];
    if s.keep_awake.active {
        let why = s.keep_awake.reason.as_deref().unwrap_or("busy");
        spans.push(Span::from(format!(" · ☕ awake: {why}")).yellow());
    }
    Line::from(spans)
}

fn uptime(secs: u64) -> String {
    match secs {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h{}m", s / 3600, (s % 3600) / 60),
        s => format!("{}d{}h", s / 86_400, (s % 86_400) / 3600),
    }
}

fn draw_builds(app: &App, frame: &mut Frame, area: Rect) {
    let (mut queue, _) = builds::split(&app.data);
    queue.retain(|b| app.matches_project_name(crate::app::ViewId::Dashboard, b.project.as_deref()));
    let lines: Vec<Line> = if app.data.builds.is_none() {
        vec![Line::from("loading…".dim())]
    } else if queue.is_empty() {
        vec![Line::from("no queued or running builds".dim())]
    } else {
        queue
            .iter()
            .map(|b| {
                Line::from(vec![
                    Span::styled(format!("{:<8} ", b.state), fmt::state_style(&b.state)),
                    Span::from(format!("{} ", b.short_id)).dim(),
                    Span::from(b.command.clone()),
                ])
            })
            .collect()
    };
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(format!(" Builds ({}) ", queue.len()))),
        area,
    );
}

fn review_line(r: &ReviewDto) -> Line<'static> {
    let mut spans = vec![Span::from(format!("  {} ", r.short_id)).dim()];
    if let Some(marker) = fmt::run_verdict_marker(r) {
        spans.extend([marker, Span::from(" ")]);
    }
    spans.extend([
        Span::from(format!("{}#{} ", r.repo, r.number)),
        Span::from(r.title.clone()).dim(),
    ]);
    Line::from(spans)
}

fn draw_reviews(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = Vec::new();
    match &app.data.reviews {
        None => lines.push(Line::from("loading…".dim())),
        Some(runs) => {
            let runs: Vec<&ReviewDto> = runs
                .iter()
                .filter(|r| app.matches_project_id(crate::app::ViewId::Dashboard, &r.project_id))
                .collect();
            if runs.is_empty() {
                lines.push(Line::from("no review runs yet".dim()));
            }
            for state in REVIEW_GROUPS {
                let group: Vec<&ReviewDto> =
                    runs.iter().copied().filter(|r| r.state == *state).collect();
                if group.is_empty() {
                    continue;
                }
                lines.push(Line::from(Span::styled(
                    format!("{state} ({})", group.len()),
                    fmt::state_style(state).bold(),
                )));
                lines.extend(group.iter().take(PER_STATE).map(|r| review_line(r)));
                if group.len() > PER_STATE {
                    lines.push(Line::from(
                        format!("  … {} more", group.len() - PER_STATE).dim(),
                    ));
                }
            }
        }
    }
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" Reviews ")),
        area,
    );
}

/// A short description of an event's payload: ids, repo#number, state.
fn payload_summary(e: &EventDto) -> String {
    let p = &e.payload;
    let get = |k: &str| p.get(k).and_then(serde_json::Value::as_str);
    let mut parts = Vec::new();
    if let (Some(repo), Some(n)) = (
        get("repo"),
        p.get("number").and_then(serde_json::Value::as_u64),
    ) {
        parts.push(format!("{repo}#{n}"));
    }
    for key in ["build_id", "review_id", "task_id", "id"] {
        if let Some(id) = get(key) {
            parts.push(
                id.get(id.len().saturating_sub(8)..)
                    .unwrap_or(id)
                    .to_string(),
            );
            break;
        }
    }
    for key in ["slug", "command", "name", "state", "mode", "reason"] {
        if let Some(v) = get(key) {
            parts.push(v.to_string());
        }
    }
    parts.join(" ")
}

fn draw_events(app: &App, frame: &mut Frame, area: Rect) {
    let visible: Vec<&EventDto> = app
        .events
        .iter()
        .filter(|e| app.matches_event(crate::app::ViewId::Dashboard, e))
        .take(EVENTS_SHOWN)
        .collect();
    let lines: Vec<Line> = if visible.is_empty() {
        vec![Line::from("no events since the TUI started".dim())]
    } else {
        visible
            .into_iter()
            .map(|e| {
                Line::from(vec![
                    Span::from(format!("{} ", fmt::clock(&e.at))).dim(),
                    Span::from(format!("{:<18} ", e.kind)).bold(),
                    Span::from(
                        e.project
                            .clone()
                            .map(|p| format!("{p} "))
                            .unwrap_or_default(),
                    ),
                    Span::from(payload_summary(e)),
                ])
            })
            .collect()
    };
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .block(Block::bordered().title(" Recent events ")),
        area,
    );
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyCode;

    use crate::app::update;
    use crate::effect::Effect;
    use crate::msg::Msg;
    use crate::testutil::*;

    #[test]
    fn renders_builds_reviews_and_events() {
        let mut app = app();
        let mut e = event(3, "review.drafted");
        e.payload = serde_json::json!({"review_id": "0000review1", "repo": "o/a", "number": 12});
        update(&mut app, Msg::Event(e));
        let screen = render(&app, 140, 30);
        assert!(screen.contains("Builds (2)"), "{screen}");
        assert!(screen.contains("cargo test"));
        assert!(screen.contains("drafted (1)"));
        assert!(screen.contains("running (1)"));
        assert!(screen.contains("o/b#7"));
        assert!(screen.contains("review.drafted"));
        assert!(screen.contains("o/a#12 0review1"));
        assert!(screen.contains("1 project"));
        // The drafted run (request_changes) has its marker; running ones have none.
        assert!(screen.contains("rev00001 ✘ o/b#7"), "{screen}");
        assert!(screen.contains("rev00002 o/a#3"), "{screen}");
        let buffer = render_buffer(&app, 140, 30);
        let marks = find_symbol(&buffer, "✘");
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert_eq!(marks[0].2, ratatui::style::Color::Red);
    }

    #[test]
    fn shows_why_the_machine_is_kept_awake() {
        let mut app = app();
        assert!(!render(&app, 200, 30).contains("awake"));
        let mut status = status();
        status.keep_awake.active = true;
        status.keep_awake.reason = Some("2 reviews running".into());
        update(&mut app, Msg::Loaded(crate::msg::Loaded::Status(status)));
        let screen = render(&app, 200, 30);
        assert!(screen.contains('☕'), "{screen}");
        assert!(screen.contains("awake: 2 reviews running"), "{screen}");
    }

    #[test]
    fn renders_the_cost_panel_with_the_cap_and_a_sparkline() {
        let mut app = app();
        let row = |key: &str, usd: f64| vett_api::CostRowDto {
            key: key.into(),
            calls: 1,
            cost_usd: usd,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        };
        let summary = vett_api::CostSummaryDto {
            today: vec![row("review", 1.5)],
            today_total: row("total", 1.5),
            week: vec![row("review", 4.25), row("helper", 0.5)],
            week_total: row("total", 4.75),
            daily: (0..7)
                .map(|i| vett_api::CostDayDto {
                    day: format!("2026-11-2{i}"),
                    cost_usd: f64::from(i),
                })
                .collect(),
            cap: vett_api::CostCapDto {
                cap_usd: Some(2.0),
                spent_usd: 1.5,
                level: "warn".into(),
                scope: "global".into(),
            },
            note: "n".into(),
        };
        update(&mut app, Msg::Loaded(crate::msg::Loaded::Costs(summary)));
        let screen = render(&app, 160, 40);
        assert!(screen.contains("Agent cost"), "{screen}");
        assert!(
            screen.contains("today $1.50  7d $4.75  ▁▂▃▅▆▇█"),
            "{screen}"
        );
        assert!(screen.contains("cap $2.00 (global): warn"), "{screen}");
        assert!(
            screen.contains("review     today $   1.50  7d $   4.25"),
            "{screen}"
        );
        assert!(
            screen.contains("helper     today $   0.00  7d $   0.50"),
            "{screen}"
        );
        assert!(
            screen.contains("launched sessions are not tracked"),
            "{screen}"
        );
    }

    #[test]
    fn renders_loading_and_empty_states() {
        let app = app_fresh();
        let screen = render(&app, 100, 24);
        assert!(screen.contains("loading…"), "{screen}");
        assert!(screen.contains("no events since the TUI started"));
    }

    #[test]
    fn space_and_c_toggle_focused_projects_directly_from_dashboard() {
        let mut app = app();
        update(
            &mut app,
            Msg::Loaded(crate::msg::Loaded::Projects(vec![
                vett_api::ProjectDto {
                    id: "p1".into(),
                    name: "alpha".into(),
                    root: "/tmp/alpha".into(),
                    repo: "o/alpha".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
                vett_api::ProjectDto {
                    id: "p2".into(),
                    name: "beta".into(),
                    root: "/tmp/beta".into(),
                    repo: "o/beta".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
            ])),
        );
        let initial = render(&app, 140, 30);
        assert!(initial.contains("Projects (2)"), "{initial}");
        assert!(initial.contains("o/alpha"), "{initial}");

        // Press Space on first project -> focuses o/alpha immediately.
        update(&mut app, key(' '));
        assert_eq!(app.focused_projects, vec!["p1".to_string()]);
        let focused = render(&app, 140, 30);
        assert!(focused.contains("Focus: o/alpha"), "{focused}");
        assert!(focused.contains("1/2 focused"), "{focused}");

        // Press c -> clears focus back to all.
        update(&mut app, key('c'));
        assert_eq!(app.focused_projects, Vec::<String>::new());
        let cleared = render(&app, 140, 30);
        assert!(!cleared.contains("Focus:"), "{cleared}");
    }

    #[test]
    fn enter_opens_project_inspect_popup_and_actions() {
        let mut app = app();
        update(
            &mut app,
            Msg::Loaded(crate::msg::Loaded::Projects(vec![
                vett_api::ProjectDto {
                    id: "p1".into(),
                    name: "alpha".into(),
                    root: "/tmp/alpha".into(),
                    repo: "o/alpha".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
                vett_api::ProjectDto {
                    id: "p2".into(),
                    name: "beta".into(),
                    root: "/tmp/beta".into(),
                    repo: "o/beta".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
            ])),
        );

        update(&mut app, code(KeyCode::Enter));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Project: alpha"), "{screen}");
        assert!(screen.contains("/tmp/alpha"), "{screen}");
        assert!(screen.contains("terminal"), "{screen}");
        assert!(screen.contains("vscode"), "{screen}");
        assert!(screen.contains("new task"), "{screen}");

        update(&mut app, key('f'));
        assert_eq!(app.focused_projects, vec!["p1".to_string()]);
        assert!(app.modal.is_none());

        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, key('t'));
        assert_eq!(
            fx,
            vec![Effect::OpenShell {
                path: "/tmp/alpha".into(),
                project: "alpha".into(),
            }]
        );

        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('n'));
        assert!(matches!(
            app.modal,
            Some(crate::app::Modal::NewTask(ref f)) if f.project == "alpha"
        ));
    }
}
