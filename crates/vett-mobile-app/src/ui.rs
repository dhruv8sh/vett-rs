//! The app shell: top bar, bottom navigation, sheets. Every tap becomes a
//! [`Msg`]; effects go to the backend.

use eframe::egui::{self, Align, Layout, RichText};
use vett_mobile::{Connection, Dashboard, Effect, Msg, View};

use crate::backend::Backend;
use crate::{icons, theme, views, widgets};

/// Bottom navigation: the four most used views, then "More".
const PRIMARY: [(View, &str); 4] = [
    (View::Dashboard, "Home"),
    (View::Reviews, "Reviews"),
    (View::Prs, "PRs"),
    (View::Tasks, "Tasks"),
];
/// Behind "More".
const SECONDARY: [View; 4] = [
    View::Builds,
    View::Milestones,
    View::Worktrees,
    View::Settings,
];

#[derive(Default, PartialEq, Eq)]
enum Sheet {
    #[default]
    None,
    More,
    Projects,
}

pub struct MobileApp {
    dashboard: Dashboard,
    backend: Backend,
    sheet: Sheet,
}

impl MobileApp {
    pub fn new(backend: Backend) -> Self {
        let mut app = Self {
            dashboard: Dashboard::default(),
            backend,
            sheet: Sheet::None,
        };
        if matches!(app.backend, Backend::Demo) {
            app.send(Msg::Connected, None);
        }
        app
    }

    pub(crate) fn send(&mut self, msg: Msg, ctx: Option<&egui::Context>) {
        let mut queue = vec![msg];
        while let Some(msg) = queue.pop() {
            for effect in self.dashboard.update(msg) {
                if effect == Effect::Exit {
                    if let Some(ctx) = ctx {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                } else if let Some(reply) = self.backend.run(effect) {
                    queue.push(reply);
                }
            }
        }
    }
}

impl eframe::App for MobileApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut msgs = self.backend.poll();
        // winit maps Android's back button to BrowserBack; Escape is the desktop preview's.
        if ctx.input(|i| i.key_pressed(egui::Key::BrowserBack) || i.key_pressed(egui::Key::Escape))
        {
            if self.sheet == Sheet::None {
                msgs.push(Msg::Back);
            } else {
                self.sheet = Sheet::None;
            }
        }

        let detail = self.dashboard.screen().is_some();
        egui::Panel::top("top")
            .frame(theme::bar_frame())
            .show(ui, |ui| {
                if detail {
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new(icons::BACK).size(24.0))
                                    .frame(false),
                            )
                            .clicked()
                        {
                            msgs.push(Msg::Back);
                        }
                        ui.label(RichText::new(self.dashboard.view().title()).color(theme::WEAK));
                    });
                } else {
                    self.top_bar(ui, &mut msgs);
                }
            });
        if !detail {
            egui::Panel::bottom("nav")
                .frame(
                    egui::Frame::new()
                        .fill(theme::SURFACE)
                        .stroke(egui::Stroke::new(1.0, theme::STROKE))
                        .inner_margin(egui::Margin::symmetric(6, 6)),
                )
                .show(ui, |ui| self.bottom_nav(ui, &mut msgs));
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(14, 6)),
            )
            .show(ui, |ui| {
                // The screen's width, fixed: content wider than it must wrap,
                // not widen the scroll area (it only scrolls vertically).
                let width = ui.available_width();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        views::show(ui, &self.dashboard, &mut msgs);
                    });
            });

        match self.sheet {
            Sheet::None => {}
            Sheet::More => self.more_sheet(&ctx, &mut msgs),
            Sheet::Projects => self.projects_sheet(&ctx, &mut msgs),
        }

        for msg in msgs {
            self.send(msg, Some(&ctx));
        }
    }
}

impl MobileApp {
    fn top_bar(&mut self, ui: &mut egui::Ui, msgs: &mut Vec<Msg>) {
        let d = &self.dashboard;
        ui.horizontal(|ui| {
            let name = d.selected().map_or("vett", |p| p.name.as_str());
            let picker = ui
                .scope(|ui| {
                    widgets::avatar(ui, name, 38.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(
                            RichText::new(format!("{name} {}", icons::PICK))
                                .size(18.0)
                                .strong(),
                        );
                        let sub = d.selected().map_or("no project", |p| p.repo.as_str());
                        ui.label(RichText::new(sub).small().color(theme::WEAK));
                    });
                })
                .response
                .interact(egui::Sense::click());
            if picker.clicked() && d.projects().len() > 1 {
                self.sheet = Sheet::Projects;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new(icons::REFRESH).size(22.0)).frame(false))
                    .clicked()
                {
                    msgs.push(Msg::Refresh);
                }
                let (color, text) = match d.connection() {
                    Connection::Connecting => (theme::WAIT, "connecting".to_string()),
                    Connection::Connected => (theme::GOOD, self.backend.label().to_string()),
                    Connection::Offline(_) => (theme::BAD, "offline".to_string()),
                };
                ui.label(RichText::new(text).small().color(theme::WEAK));
                widgets::dot(ui, color);
            });
        });
        if let Connection::Offline(why) = d.connection() {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(theme::tint(theme::BAD, 30))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(icons::OFFLINE).color(theme::BAD));
                        ui.add(
                            egui::Label::new(RichText::new(why).small().color(theme::BAD)).wrap(),
                        );
                    });
                });
        }
    }

    fn bottom_nav(&mut self, ui: &mut egui::Ui, msgs: &mut Vec<Msg>) {
        let current = self.dashboard.view();
        ui.columns(5, |cols| {
            for (col, (view, label)) in cols.iter_mut().zip(PRIMARY) {
                if nav_button(col, views::view_icon(view), label, current == view) {
                    msgs.push(Msg::Show(view));
                    self.sheet = Sheet::None;
                }
            }
            let in_more = SECONDARY.contains(&current);
            if nav_button(
                &mut cols[4],
                icons::MORE,
                "More",
                in_more || self.sheet == Sheet::More,
            ) {
                self.sheet = if self.sheet == Sheet::More {
                    Sheet::None
                } else {
                    Sheet::More
                };
            }
        });
    }

    fn more_sheet(&mut self, ctx: &egui::Context, msgs: &mut Vec<Msg>) {
        let picked = sheet(ctx, "more", |ui| {
            let mut picked = None;
            for view in SECONDARY {
                let row = sheet_row(
                    ui,
                    views::view_icon(view),
                    view.title(),
                    self.dashboard.view() == view,
                );
                if row {
                    picked = Some(view);
                }
            }
            picked
        });
        match picked {
            SheetResult::Picked(view) => {
                msgs.push(Msg::Show(view));
                self.sheet = Sheet::None;
            }
            SheetResult::Dismissed => self.sheet = Sheet::None,
            SheetResult::Open => {}
        }
    }

    fn projects_sheet(&mut self, ctx: &egui::Context, msgs: &mut Vec<Msg>) {
        let selected = self.dashboard.selected().map(|p| p.id.clone());
        let projects: Vec<(String, String)> = self
            .dashboard
            .projects()
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let picked = sheet(ctx, "projects", |ui| {
            let mut picked = None;
            for (id, name) in &projects {
                let on = selected.as_deref() == Some(id.as_str());
                let row = ui
                    .horizontal(|ui| {
                        ui.set_min_height(theme::TOUCH);
                        widgets::avatar(ui, name, 30.0);
                        let text = RichText::new(name).size(17.0);
                        ui.label(if on {
                            text.strong().color(theme::ACCENT)
                        } else {
                            text
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if row.clicked() {
                    picked = Some(id.clone());
                }
            }
            picked
        });
        match picked {
            SheetResult::Picked(id) => {
                msgs.push(Msg::SelectProject(id));
                self.sheet = Sheet::None;
            }
            SheetResult::Dismissed => self.sheet = Sheet::None,
            SheetResult::Open => {}
        }
    }
}

fn nav_button(ui: &mut egui::Ui, glyph: &str, label: &str, on: bool) -> bool {
    let color = if on { theme::ACCENT } else { theme::WEAK };
    let response = ui
        .vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.set_min_height(theme::TOUCH);
            let fill = if on {
                theme::tint(theme::ACCENT, 40)
            } else {
                egui::Color32::TRANSPARENT
            };
            egui::Frame::new()
                .fill(fill)
                .corner_radius(egui::CornerRadius::same(255))
                .inner_margin(egui::Margin::symmetric(16, 3))
                .show(ui, |ui| {
                    let icon = if on {
                        icons::filled(glyph, 22.0)
                    } else {
                        RichText::new(glyph).size(22.0)
                    };
                    ui.label(icon.color(color))
                });
            ui.label(RichText::new(label).small().color(color));
        })
        .response
        .interact(egui::Sense::click());
    response.clicked()
}

enum SheetResult<T> {
    Open,
    Picked(T),
    Dismissed,
}

/// A bottom sheet over a dimmed screen; tapping the dim area dismisses it.
fn sheet<T>(
    ctx: &egui::Context,
    id: &str,
    body: impl FnOnce(&mut egui::Ui) -> Option<T>,
) -> SheetResult<T> {
    let screen = ctx.content_rect();
    let dim = egui::Area::new(egui::Id::unique((id, "dim")))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(150));
            response.clicked()
        })
        .inner;
    let picked = egui::Area::new(egui::Id::unique((id, "sheet")))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::STROKE))
                .corner_radius(egui::CornerRadius {
                    nw: 22,
                    ne: 22,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(egui::Margin {
                    left: 20,
                    right: 20,
                    top: 10,
                    bottom: 24,
                })
                .show(ui, |ui| {
                    ui.set_width(screen.width() - 40.0);
                    ui.vertical_centered(|ui| {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(36.0, 4.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 2.0, theme::STROKE);
                    });
                    ui.add_space(10.0);
                    body(ui)
                })
                .inner
        })
        .inner;
    match picked {
        Some(t) => SheetResult::Picked(t),
        None if dim => SheetResult::Dismissed,
        None => SheetResult::Open,
    }
}

fn sheet_row(ui: &mut egui::Ui, glyph: &str, label: &str, on: bool) -> bool {
    let color = if on { theme::ACCENT } else { theme::TEXT };
    ui.horizontal(|ui| {
        ui.set_min_height(theme::TOUCH);
        ui.set_min_width(ui.available_width());
        widgets::icon_badge(
            ui,
            glyph,
            if on { theme::ACCENT } else { theme::WEAK },
            36.0,
        );
        ui.add_space(4.0);
        ui.label(RichText::new(label).size(17.0).color(color));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(icons::INTO).color(theme::STROKE));
        });
    })
    .response
    .interact(egui::Sense::click())
    .clicked()
}
