//! The overview: daemon queue, agent cost, reviews by state, projects in focus, events.

use eframe::egui::{self, RichText, Ui};
use vett_tui::views::dashboard::sorted_projects;

use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind};

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let app = &eng.app;
    let subtitle = app.data.status.as_ref().map_or_else(String::new, |s| {
        format!(
            "vettd {} · up {} · {} projects",
            s.version,
            uptime(s.uptime_secs),
            s.projects
        )
    });
    widgets::page_header(ui, "Dashboard", &subtitle, |_| {});
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            stats(ui, eng);
            ui.add_space(10.0);
            // Match the Classic TUI layout: top row = Builds | Reviews, bottom row = Projects |
            // Agent cost | Recent events (stacking cleanly on narrow windows).
            if ui.available_width() >= 760.0 {
                ui.columns(2, |cols| {
                    builds(&mut cols[0], eng);
                    reviews(&mut cols[1], eng);
                });
                ui.add_space(10.0);
                ui.columns(3, |cols| {
                    projects(&mut cols[0], eng);
                    costs(&mut cols[1], eng);
                    events(&mut cols[2], eng);
                });
            } else {
                builds(ui, eng);
                ui.add_space(10.0);
                reviews(ui, eng);
                ui.add_space(10.0);
                projects(ui, eng);
                ui.add_space(10.0);
                costs(ui, eng);
                ui.add_space(10.0);
                events(ui, eng);
            }
        });
}

fn uptime(secs: u64) -> String {
    match secs {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h {}m", s / 3600, (s % 3600) / 60),
        s => format!("{}d {}h", s / 86_400, (s % 86_400) / 3600),
    }
}

fn stats(ui: &mut Ui, eng: &Engine) {
    let app = &eng.app;
    let s = app.data.status.as_ref();
    let n = |f: fn(&vett_api::StatusDto) -> usize| s.map_or(0, f);
    let today = app.data.costs.as_ref().map(|c| c.today_total.cost_usd);
    ui.horizontal_wrapped(|ui| {
        let busy = |v: usize| if v > 0 { theme::YELLOW } else { theme::TEXT };
        widgets::stat(
            ui,
            "BUILDS",
            &n(|s| s.builds_running).to_string(),
            &format!("{} queued", n(|s| s.builds_queued)),
            busy(n(|s| s.builds_running)),
        );
        widgets::stat(
            ui,
            "REVIEWS RUNNING",
            &n(|s| s.reviews_running).to_string(),
            &format!("{} queued", n(|s| s.reviews_queued)),
            busy(n(|s| s.reviews_running)),
        );
        widgets::stat(
            ui,
            "DRAFTS TO POST",
            &n(|s| s.reviews_drafted).to_string(),
            "waiting for you",
            if n(|s| s.reviews_drafted) > 0 {
                theme::ACCENT
            } else {
                theme::TEXT
            },
        );
        widgets::stat(
            ui,
            "TASKS",
            &app.data.tasks.as_ref().map_or(0, Vec::len).to_string(),
            "across projects",
            theme::TEXT,
        );
        widgets::stat(
            ui,
            "COST TODAY",
            &today.map_or("—".into(), |c| format!("${c:.2}")),
            "agent calls",
            theme::TEXT,
        );
    });
}

fn builds(ui: &mut Ui, eng: &mut Engine) {
    let mut go = false;
    widgets::titled_card(
        ui,
        "Builds",
        |ui| {
            go = widgets::button(ui, Kind::Ghost, "Open →").clicked();
        },
        |ui| {
            let Some(list) = &eng.app.data.builds else {
                widgets::loading(ui, "builds");
                return;
            };
            if list.is_empty() {
                widgets::dim(ui, "No builds queued or running.");
                return;
            }
            let mut by: Vec<(String, usize)> = Vec::new();
            for b in list {
                match by.iter_mut().find(|(s, _)| *s == b.state) {
                    Some((_, n)) => *n += 1,
                    None => by.push((b.state.clone(), 1)),
                }
            }
            ui.horizontal_wrapped(|ui| {
                for (s, n) in &by {
                    theme::pill(ui, &format!("{s} {n}"), widgets::status_color(s));
                }
            });
            ui.add_space(6.0);
            for b in vett_tui::views::builds::ordered(&eng.app)
                .into_iter()
                .take(6)
            {
                ui.horizontal(|ui| {
                    widgets::status(ui, &b.state);
                    widgets::mono(ui, b.project.as_deref().unwrap_or("local"));
                    widgets::clipped(ui, &b.command);
                });
            }
        },
    );
    if go {
        eng.app.view = vett_tui::app::ViewId::Builds;
    }
}

fn reviews(ui: &mut Ui, eng: &mut Engine) {
    let mut go = false;
    widgets::titled_card(
        ui,
        "Reviews",
        |ui| {
            go = widgets::button(ui, Kind::Ghost, "Open →").clicked();
        },
        |ui| {
            let Some(list) = &eng.app.data.reviews else {
                widgets::loading(ui, "reviews");
                return;
            };
            let mut by: Vec<(String, usize)> = Vec::new();
            for r in list {
                match by.iter_mut().find(|(s, _)| *s == r.state) {
                    Some((_, n)) => *n += 1,
                    None => by.push((r.state.clone(), 1)),
                }
            }
            ui.horizontal_wrapped(|ui| {
                for (s, n) in &by {
                    theme::pill(ui, &format!("{s} {n}"), widgets::status_color(s));
                }
            });
            ui.add_space(6.0);
            for r in list.iter().take(6) {
                ui.horizontal(|ui| {
                    widgets::status(ui, &r.state);
                    widgets::mono(
                        ui,
                        &format!("{}#{}", super::reviews::short(&r.repo), r.number),
                    );
                    widgets::clipped(ui, &r.title);
                });
            }
        },
    );
    if go {
        eng.app.view = vett_tui::app::ViewId::Reviews;
    }
}

fn costs(ui: &mut Ui, eng: &Engine) {
    widgets::titled_card(
        ui,
        "Agent cost",
        |_| {},
        |ui| {
            let Some(c) = &eng.app.data.costs else {
                widgets::loading(ui, "costs");
                return;
            };
            ui.horizontal(|ui| {
                ui.label(theme::strong(format!("${:.2}", c.today_total.cost_usd)).size(22.0));
                widgets::dim(ui, "today");
                ui.add_space(12.0);
                ui.label(
                    theme::strong(format!("${:.2}", c.week_total.cost_usd))
                        .size(16.0)
                        .color(theme::TEXT2),
                );
                widgets::dim(ui, "7 days");
            });
            if let Some(cap) = c.cap.cap_usd {
                #[allow(clippy::cast_possible_truncation)]
                let frac = (c.cap.spent_usd / cap) as f32;
                widgets::progress(
                    ui,
                    frac,
                    if frac > 0.9 {
                        theme::RED
                    } else {
                        theme::ACCENT
                    },
                );
                widgets::dim(
                    ui,
                    &format!("${:.2} of ${cap:.2} {} cap", c.cap.spent_usd, c.cap.scope),
                );
            }
            ui.add_space(6.0);
            let days: Vec<f64> = c.daily.iter().map(|d| d.cost_usd).collect();
            widgets::bars(ui, &days, 48.0, theme::ACCENT);
            ui.add_space(6.0);
            egui::Grid::new("cost-rows")
                .num_columns(3)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    for r in &c.today {
                        let week = c
                            .week
                            .iter()
                            .find(|w| w.key == r.key)
                            .map_or(0.0, |w| w.cost_usd);
                        widgets::dim(ui, &r.key);
                        ui.label(RichText::new(format!("${:.2}", r.cost_usd)).monospace());
                        ui.label(
                            RichText::new(format!("${week:.2} / 7d"))
                                .monospace()
                                .color(theme::TEXT3),
                        );
                        ui.end_row();
                    }
                });
            if !c.note.is_empty() {
                ui.label(RichText::new(&c.note).small().color(theme::TEXT3));
            }
        },
    );
}

fn projects(ui: &mut Ui, eng: &mut Engine) {
    let mut toggle = None;
    let mut clear = false;
    widgets::titled_card(
        ui,
        "Projects",
        |ui| {
            if !eng.app.focused_projects.is_empty() {
                clear = widgets::button(ui, Kind::Ghost, "Show all").clicked();
            }
        },
        |ui| {
            let list = sorted_projects(&eng.app);
            if list.is_empty() {
                widgets::empty(
                    ui,
                    "\u{E464}",
                    "No projects",
                    "Register one with `vett project add`.",
                );
            }
            for (i, p) in list.iter().enumerate() {
                let focused = eng.app.focused_projects.contains(&p.id);
                ui.horizontal(|ui| {
                    let mut on = focused;
                    if ui
                        .checkbox(&mut on, "")
                        .on_hover_text("focus on this project")
                        .changed()
                    {
                        toggle = Some(i);
                    }
                    ui.label(theme::strong(&p.name));
                    widgets::dim(ui, &p.repo);
                });
            }
            if eng.app.focused_projects.is_empty() {
                ui.label(
                    RichText::new("Showing every project. Tick some to focus.")
                        .small()
                        .color(theme::TEXT3),
                );
            }
        },
    );
    if let Some(i) = toggle {
        let len = vett_tui::views::dashboard::projects_len(&eng.app);
        eng.app.dashboard.sel.set_cursor(i, len);
        eng.press(' ');
    }
    if clear {
        eng.press('c');
    }
}

fn events(ui: &mut Ui, eng: &Engine) {
    widgets::titled_card(
        ui,
        "Recent events",
        |_| {},
        |ui| {
            if eng.app.events.is_empty() {
                widgets::dim(ui, "No events since the window opened.");
            }
            for e in eng.app.events.iter().take(10) {
                ui.horizontal(|ui| {
                    widgets::dim(ui, &widgets::when(&e.at));
                    theme::pill(ui, &e.kind, widgets::status_color(&e.kind));
                    widgets::dim(ui, e.project.as_deref().unwrap_or(""));
                });
            }
        },
    );
}
