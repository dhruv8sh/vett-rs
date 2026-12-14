//! The app shell: top bar, bottom navigation, sheets. Every tap becomes a
//! [`Msg`]; effects go to the backend.

use eframe::egui::{self, Align, Layout, RichText};
use vett_mobile::{Action, Connection, Dashboard, Effect, Msg, View};

use crate::backend::Backend;
use crate::pairing::PairScreen;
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

#[derive(Default, Clone, Copy, PartialEq, Eq)]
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
    /// How far the list is pulled down past its top (pull to refresh).
    pull: f32,
    /// When the current toast appeared (seconds, egui time).
    toast_at: Option<f64>,
    /// Where the system bars' sizes come from; none on desktop.
    insets: Option<Box<dyn Fn() -> Option<crate::Insets>>>,
    /// Where the pairing is kept (phone); `None` when not pairing at all.
    store: Option<std::path::PathBuf>,
    /// The pairing screen, while it is shown.
    pair: Option<PairScreen>,
    /// Whether back closes the pairing screen (opened from More, over data).
    pair_closable: bool,
}

impl MobileApp {
    pub fn new(backend: Backend) -> Self {
        let mut app = Self {
            dashboard: Dashboard::default(),
            backend,
            sheet: Sheet::None,
            pull: 0.0,
            toast_at: None,
            insets: None,
            store: None,
            pair: None,
            pair_closable: false,
        };
        if matches!(app.backend, Backend::Demo) {
            app.send(Msg::Connected, None);
        }
        app
    }

    /// The app on a phone: the saved computer's daemon, or the pairing
    /// screen when there is none (or it cannot be reached at start).
    pub fn paired(dir: std::path::PathBuf, ctx: &egui::Context) -> Self {
        let mut app = Self::new(Backend::Demo);
        match crate::paired::load(&dir) {
            Some(saved) => {
                if let Err(e) = app.connect(&saved, ctx) {
                    app.pair = Some(PairScreen::again(&saved.endpoint.addr, Some(e.to_string())));
                }
            }
            None => app.pair = Some(PairScreen::default()),
        }
        app.store = Some(dir);
        app
    }

    /// Switches to `saved`'s daemon, starting over with its data.
    fn connect(
        &mut self,
        saved: &crate::paired::Paired,
        ctx: &egui::Context,
    ) -> std::io::Result<()> {
        let client = vett_client::Client::remote(saved.endpoint.clone());
        self.backend = Backend::Daemon(Box::new(crate::backend::Daemon::start(
            client,
            ctx.clone(),
        )?));
        self.dashboard = Dashboard::default();
        self.sheet = Sheet::None;
        Ok(())
    }

    /// Android's back button (winit's `BrowserBack`; Escape in the preview).
    fn back_key(&mut self, ctx: &egui::Context, msgs: &mut Vec<Msg>) {
        if !ctx.input(|i| i.key_pressed(egui::Key::BrowserBack) || i.key_pressed(egui::Key::Escape))
        {
            return;
        }
        if self.pair.is_some() {
            // Back leaves the pairing screen only if something is behind it.
            if self.pair_closable {
                self.pair = None;
            } else {
                msgs.push(Msg::Back);
            }
        } else if self.sheet == Sheet::None || self.dashboard.confirm().is_some() {
            msgs.push(Msg::Back);
        } else {
            self.sheet = Sheet::None;
        }
    }

    /// The pairing screen in place of everything else.
    fn pairing_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let bars = self.bars(ctx);
        ctx.data_mut(|d| d.insert_temp(bars_id(), bars));
        let mut msgs = Vec::new();
        self.back_key(ctx, &mut msgs);
        for msg in msgs {
            self.send(msg, Some(ctx));
        }
        let Some(screen) = self.pair.as_mut() else {
            return;
        };
        let mut outcome = None;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 20i8.saturating_add(bars.left),
                        right: 20i8.saturating_add(bars.right),
                        top: 16i8.saturating_add(bars.top),
                        bottom: 16i8.saturating_add(bars.bottom),
                    }),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        outcome = screen.show(ui);
                    });
            });
        match outcome {
            Some(crate::pairing::Outcome::Paired(saved)) => {
                if let Some(dir) = &self.store
                    && let Err(e) = crate::paired::save(dir, &saved)
                {
                    self.pair = Some(PairScreen::again(
                        &saved.endpoint.addr,
                        Some(format!("cannot save the pairing: {e}")),
                    ));
                    return;
                }
                match self.connect(&saved, ctx) {
                    Ok(()) => self.pair = None,
                    Err(e) => {
                        self.pair =
                            Some(PairScreen::again(&saved.endpoint.addr, Some(e.to_string())));
                    }
                }
                ctx.request_repaint();
            }
            Some(crate::pairing::Outcome::Demo) => {
                self.pair = None;
                self.backend = Backend::Demo;
                self.dashboard = Dashboard::default();
                self.send(Msg::Connected, Some(ctx));
                ctx.request_repaint();
            }
            None => {}
        }
    }

    /// Where the system bars' sizes come from (Android); none on desktop.
    #[must_use]
    pub fn with_insets(mut self, insets: impl Fn() -> Option<crate::Insets> + 'static) -> Self {
        self.insets = Some(Box::new(insets));
        self
    }

    /// Space the system bars, notches and gesture areas take on each side,
    /// in points. Read every frame, so rotation and cutouts follow along.
    fn bars(&self, ctx: &egui::Context) -> egui::Margin {
        let Some(f) = &self.insets else {
            return egui::Margin::ZERO; // desktop: no system bars inside the window
        };
        // Not reported (yet, or ever on some systems): keep clear of the
        // usual status and gesture bars rather than draw under them.
        let px = f().unwrap_or(crate::Insets::FALLBACK_DP.scaled(ctx.pixels_per_point()));
        let ppp = ctx.pixels_per_point();
        egui::Margin {
            left: pad(0, px.left / ppp),
            right: pad(0, px.right / ppp),
            top: pad(0, px.top / ppp),
            bottom: pad(0, px.bottom / ppp),
        }
    }

    pub(crate) fn send(&mut self, msg: Msg, ctx: Option<&egui::Context>) {
        let mut queue = vec![msg];
        while let Some(msg) = queue.pop() {
            for effect in self.dashboard.update(msg) {
                if effect == Effect::Exit {
                    #[cfg(target_os = "android")]
                    {
                        let _ = ctx;
                        crate::android_service::move_to_back();
                    }
                    #[cfg(not(target_os = "android"))]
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
        self.tapped_notification(&ctx, &mut msgs);
        let sheet_before = self.sheet;
        if self.pair.is_some() {
            return self.pairing_screen(ui, &ctx);
        }
        self.back_key(&ctx, &mut msgs);

        let detail = self.dashboard.screen().is_some();
        let bars = self.bars(&ctx);
        // Sheets and toasts are drawn outside the panels; they read it here.
        ctx.data_mut(|d| d.insert_temp(bars_id(), bars));
        egui::Panel::top("top")
            .frame(theme::bar_frame().inner_margin(egui::Margin {
                left: 16i8.saturating_add(bars.left),
                right: 16i8.saturating_add(bars.right),
                top: 10i8.saturating_add(bars.top),
                bottom: 10,
            }))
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
                        .fill(theme::RAIL)
                        .stroke(egui::Stroke::new(1.0, theme::STROKE))
                        .inner_margin(egui::Margin {
                            left: 6i8.saturating_add(bars.left),
                            right: 6i8.saturating_add(bars.right),
                            top: 6,
                            bottom: 6i8.saturating_add(bars.bottom),
                        }),
                )
                .show(ui, |ui| self.bottom_nav(ui, &mut msgs));
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 14i8.saturating_add(bars.left),
                        right: 14i8.saturating_add(bars.right),
                        top: 6,
                        // On detail screens nothing else sits above the gesture bar.
                        bottom: 6i8.saturating_add(if detail { bars.bottom } else { 0 }),
                    }),
            )
            .show(ui, |ui| {
                // The screen's width, fixed: content wider than it must wrap,
                // not widen the scroll area (it only scrolls vertically).
                let width = ui.available_width();
                let out = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        if self.pull > 0.0 {
                            pull_indicator(ui, self.pull);
                        }
                        views::show(ui, &self.dashboard, &mut msgs);
                    });
                self.track_pull(
                    &ctx,
                    out.state.clamped_offset().y,
                    out.inner_rect,
                    &mut msgs,
                );
            });

        self.toast(&ctx, &mut msgs);
        if let Some(action) = self.dashboard.confirm().cloned() {
            confirm_sheet(&ctx, &action, &mut msgs);
        }
        match self.sheet {
            Sheet::None => {}
            Sheet::More => self.more_sheet(&ctx, &mut msgs),
            Sheet::Projects => self.projects_sheet(&ctx, &mut msgs),
        }

        // State changes land after this frame was laid out: draw the next
        // one now, or the new screen waits for the next touch.
        if !msgs.is_empty() || self.sheet != sheet_before {
            ctx.request_repaint();
        }
        for msg in msgs {
            self.send(msg, Some(&ctx));
        }
    }
}

impl MobileApp {
    /// Pull to refresh: a downward drag while the list is at its top.
    fn track_pull(
        &mut self,
        ctx: &egui::Context,
        offset: f32,
        area: egui::Rect,
        msgs: &mut Vec<Msg>,
    ) {
        let (down, delta, released, over) = ctx.input(|i| {
            (
                i.pointer.primary_down(),
                i.pointer.delta().y,
                i.pointer.primary_released(),
                i.pointer.press_origin().is_some_and(|p| area.contains(p)),
            )
        });
        if down && over && offset <= 0.5 {
            self.pull = (self.pull + delta).clamp(0.0, PULL_MAX);
        }
        if released || !down {
            if self.pull >= PULL_TRIGGER {
                msgs.push(Msg::Refresh);
            }
            self.pull = 0.0;
        }
    }

    /// Shows the toast at the bottom; it goes away after a few seconds or a tap.
    fn toast(&mut self, ctx: &egui::Context, msgs: &mut Vec<Msg>) {
        let Some(toast) = self.dashboard.toast().cloned() else {
            self.toast_at = None;
            return;
        };
        let now = ctx.input(|i| i.time);
        let since = *self.toast_at.get_or_insert(now);
        if now - since > TOAST_SECS {
            msgs.push(Msg::DismissToast);
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let lift = f32::from(bars(ctx).bottom)
            + if self.dashboard.screen().is_some() {
                24.0
            } else {
                96.0
            };
        let (color, icon) = if toast.ok {
            (theme::GOOD, icons::OK)
        } else {
            (theme::BAD, icons::BAD)
        };
        let tapped = egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -lift))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::SURFACE_HI)
                    .stroke(egui::Stroke::new(1.0, theme::tint(color, 120)))
                    .corner_radius(egui::CornerRadius::same(255))
                    .inner_margin(egui::Margin::symmetric(18, 12))
                    .shadow(egui::Shadow {
                        offset: [0, 4],
                        blur: 16,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(120),
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(ctx.content_rect().width() - 48.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(icon).size(18.0).color(color));
                            ui.add(
                                egui::Label::new(RichText::new(&toast.text).color(theme::TEXT))
                                    .wrap(),
                            );
                        });
                    })
                    .response
                    .interact(egui::Sense::click())
                    .clicked()
            })
            .inner;
        if tapped {
            if let Some(screen) = toast.open.clone() {
                msgs.push(Msg::Open(screen));
            }
            msgs.push(Msg::DismissToast);
        }
    }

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
        // No gaps between tabs: every point of the bar belongs to one.
        ui.spacing_mut().item_spacing.x = 0.0;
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

    /// A notification tapped while the app was closed or in the background: open what it
    /// is about. Checked about once a second.
    fn tapped_notification(&self, ctx: &egui::Context, msgs: &mut Vec<Msg>) {
        let Some(dir) = &self.store else { return };
        let now = ctx.input(|i| i.time);
        let id = egui::Id::unique("vett-open-check");
        let last: f64 = ctx
            .data_mut(|d| d.get_temp(id))
            .unwrap_or(f64::NEG_INFINITY);
        if now - last < 1.0 {
            return;
        }
        ctx.data_mut(|d| d.insert_temp(id, now));
        if let Some(screen) = crate::notifier::take_open(dir) {
            msgs.push(Msg::Open(screen));
        }
    }

    fn more_sheet(&mut self, ctx: &egui::Context, msgs: &mut Vec<Msg>) {
        let toggled = std::cell::Cell::new(false);
        let background_off = self.store.as_deref().map(crate::notifier::is_off);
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
                    picked = Some(Some(view));
                }
            }
            if self.store.is_some()
                && sheet_row(ui, icons::ph::DEVICE_MOBILE, "Pair with a computer", false)
            {
                picked = Some(None);
            }
            if let Some(off) = background_off {
                let label = if off {
                    "Notifications in the background: off"
                } else {
                    "Notifications in the background: on"
                };
                if sheet_row(ui, icons::ph::BELL, label, !off) {
                    toggled.set(true);
                }
            }
            picked
        });
        if toggled.get()
            && let (Some(dir), Some(off)) = (&self.store, background_off)
        {
            // The service stops on its next check; it starts again with the app.
            if let Err(e) = crate::notifier::set_off(dir, !off) {
                msgs.push(Msg::Done(Err(format!("cannot change the setting: {e}"))));
            } else if off {
                msgs.push(Msg::Done(Ok(
                    "Background notifications on; they start with the app".into(),
                )));
            } else {
                msgs.push(Msg::Done(Ok("Background notifications off".into())));
            }
        }
        match picked {
            SheetResult::Picked(Some(view)) => {
                msgs.push(Msg::Show(view));
                self.sheet = Sheet::None;
            }
            SheetResult::Picked(None) => {
                // Pairing again replaces the saved computer once it succeeds;
                // until then the old one is kept on disk.
                self.sheet = Sheet::None;
                self.pair = Some(PairScreen::default());
                self.pair_closable = true;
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

/// A bottom tab. The whole column, edge to edge, is the touch target; the
/// icon pill and label are drawn inside it.
fn nav_button(ui: &mut egui::Ui, glyph: &str, label: &str, on: bool) -> bool {
    const HEIGHT: f32 = 58.0;
    let color = if on { theme::ACCENT } else { theme::WEAK };
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), HEIGHT),
        egui::Sense::click(),
    );
    let painter = ui.painter_at(rect);
    // Pressed feedback across the full target, so a tap is seen at once.
    if response.is_pointer_button_down_on() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(12),
            theme::tint(theme::ACCENT, 18),
        );
    }
    let pill = egui::Rect::from_center_size(
        egui::pos2(rect.center().x, rect.top() + 18.0),
        egui::vec2(rect.width().min(64.0), 32.0),
    );
    if on {
        painter.rect_filled(
            pill,
            egui::CornerRadius::same(255),
            theme::tint(theme::ACCENT, 40),
        );
    }
    let icon = if on {
        icons::fill_font(22.0)
    } else {
        egui::FontId::proportional(22.0)
    };
    painter.text(
        pill.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        icon,
        color,
    );
    let small = ui.style().text_styles[&egui::TextStyle::Small].clone();
    painter.text(
        egui::pos2(rect.center().x, rect.bottom() - 9.0),
        egui::Align2::CENTER_CENTER,
        label,
        small,
        color,
    );
    response.clicked()
}

fn bars_id() -> egui::Id {
    egui::Id::unique("vett-system-bars")
}

/// The system bars' margins this frame (see [`MobileApp::bars`]).
fn bars(ctx: &egui::Context) -> egui::Margin {
    ctx.data(|d| d.get_temp(bars_id()))
        .unwrap_or(egui::Margin::ZERO)
}

/// `base` plus `extra` points, as a margin (which egui keeps in an `i8`).
#[allow(clippy::cast_possible_truncation)] // clamped into range first
fn pad(base: i8, extra: f32) -> i8 {
    (f32::from(base) + extra).round().clamp(0.0, 127.0) as i8
}

const PULL_TRIGGER: f32 = 90.0;
const PULL_MAX: f32 = 140.0;
const TOAST_SECS: f64 = 3.5;

fn pull_indicator(ui: &mut egui::Ui, pull: f32) {
    let ready = pull >= PULL_TRIGGER;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), pull * 0.5),
        egui::Sense::hover(),
    );
    let color = if ready { theme::ACCENT } else { theme::WEAK };
    let label = if ready {
        "Release to refresh"
    } else {
        "Pull to refresh"
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        format!("{}  {label}", icons::REFRESH),
        egui::FontId::proportional(14.0),
        color,
    );
}

/// Asks before an action runs.
fn confirm_sheet(ctx: &egui::Context, action: &Action, msgs: &mut Vec<Msg>) {
    let result = sheet(ctx, "confirm", |ui| {
        ui.vertical_centered(|ui| {
            let color = if action.destructive() {
                theme::BAD
            } else {
                theme::ACCENT
            };
            widgets::icon_badge(
                ui,
                if action.destructive() {
                    icons::WARN
                } else {
                    icons::ph::QUESTION
                },
                color,
                56.0,
            );
            ui.add_space(10.0);
            ui.add(egui::Label::new(RichText::new(action.question()).size(19.0).strong()).wrap());
        });
        ui.add_space(16.0);
        let yes = if action.destructive() {
            widgets::Kind::Danger
        } else {
            widgets::Kind::Primary
        };
        match widgets::button_row(
            ui,
            &[
                ("", "Not now", widgets::Kind::Plain),
                (icons::OK, "Yes", yes),
            ],
        ) {
            Some(1) => Some(true),
            Some(_) => Some(false),
            None => None,
        }
    });
    match result {
        SheetResult::Picked(yes) => msgs.push(Msg::Confirm(yes)),
        SheetResult::Dismissed => msgs.push(Msg::Confirm(false)),
        SheetResult::Open => {}
    }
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
                    bottom: 24i8.saturating_add(bars(ctx).bottom),
                })
                .show(ui, |ui| {
                    ui.set_width(screen.width() - 40.0);
                    let b = bars(ctx);
                    if b.left > 0 || b.right > 0 {
                        ui.set_width(
                            screen.width() - 40.0 - f32::from(b.left) - f32::from(b.right),
                        );
                    }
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
