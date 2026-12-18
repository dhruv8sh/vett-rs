//! The views, drawn with native components from the TUI app's state. Rows come from the
//! TUI's own lists (same filter, focus and order), a click moves the TUI's own cursor, and
//! actions press the TUI's keys or run its effects, so behaviour matches `vett tui`.

mod builds;
mod dashboard;
mod milestones;
mod prs;
mod reviews;
mod settings;
mod tasks;
mod worktrees;

use eframe::egui::{self, RichText, Stroke, Ui};
use vett_tui::app::ViewId;

use crate::engine::Engine;
use crate::query::{self, Query, Row};
use crate::theme;
use crate::widgets;

/// Whether `view` has a native drawing (the rest show the TUI's own).
pub fn native(view: ViewId) -> bool {
    !matches!(view, ViewId::Graph)
}

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    // Every widget id below the view includes the shown tab, so two tabs on one base view
    // keep their own scroll positions and column widths.
    let tab = eng.app.tab_key();
    ui.push_id(tab, |ui| show_view(ui, eng));
}

fn show_view(ui: &mut Ui, eng: &mut Engine) {
    match eng.app.view {
        ViewId::Dashboard => dashboard::show(ui, eng),
        ViewId::Reviews => reviews::show(ui, eng),
        ViewId::Prs => prs::show(ui, eng),
        ViewId::Builds => builds::show(ui, eng),
        ViewId::Tasks => tasks::show(ui, eng),
        ViewId::Milestones => milestones::show(ui, eng),
        ViewId::Worktrees => worktrees::show(ui, eng),
        ViewId::Settings => settings::show(ui, eng),
        // Drawn by the TUI canvas (`native` is false).
        ViewId::Graph => {}
    }
}

/// The right-hand inspector of a view, `width` wide.
fn inspector(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    let r = egui::Panel::right(egui::Id::unique(("inspector", id, ui.scope_id())))
        .resizable(true)
        .default_size(360.0)
        .size_range(280.0..=560.0)
        .frame(
            egui::Frame::new()
                .fill(theme::BG1)
                .stroke(Stroke::new(1.0, theme::LINE))
                .corner_radius(egui::CornerRadius::same(theme::R_CARD))
                .inner_margin(egui::Margin::same(14)),
        )
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("inspector-scroll", id))
                .auto_shrink([false, false])
                .show(ui, add);
        });
    // The panel doesn't shrink the rest of `ui`: the list keeps to its left.
    let right = r.response.rect.left() - 10.0;
    let mut rest = ui.max_rect();
    rest.set_right(right.max(rest.left() + 200.0));
    ui.shrink_clip_rect(rest);
    ui.set_max_width(rest.width());
}

/// A heading inside an inspector.
fn section(ui: &mut Ui, title: &str) {
    ui.add_space(10.0);
    theme::section(ui, title);
    ui.add_space(2.0);
}

/// A log tail, monospace, scrolled to its end.
fn log(ui: &mut Ui, id: &str, text: &str, complete: bool) {
    egui::Frame::new()
        .fill(theme::BG0)
        .stroke(Stroke::new(1.0, theme::LINE))
        .corner_radius(egui::CornerRadius::same(theme::R_WIDGET))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("log", id))
                .max_height(260.0)
                .stick_to_bottom(true)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if text.is_empty() {
                        widgets::dim(
                            ui,
                            if complete {
                                "(empty)"
                            } else {
                                "waiting for output…"
                            },
                        );
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(text)
                                .monospace()
                                .size(11.5)
                                .color(theme::TEXT2),
                        )
                        .wrap(),
                    );
                });
        });
}

/// A dropdown of the filter bar: its label and the qualifier key it sets.
pub(super) struct Menu {
    pub label: &'static str,
    pub key: &'static str,
}

pub(super) const fn menu(label: &'static str, key: &'static str) -> Menu {
    Menu { label, key }
}

/// GitHub's list filter bar: a query field (`is:open label:bug -author:bot sort:updated`),
/// a dropdown per qualifier listing the values the rows have (ticking one adds or removes
/// it from the query), a sort dropdown and a clear button, plus the active custom tab's rule
/// strip. It only edits the app's `host_queries[id]` and `active_rule`: the TUI side applies
/// them (see `vett_tui::tabs::filter_for_list`), so `rows` (the TUI's own list, already
/// narrowed and sorted) is the one list the cursor and the actions index. `facets` is the same
/// list without this bar's own query (see [`unrefined`]); the dropdowns list its values.
#[allow(clippy::too_many_lines)] // query field, one dropdown per qualifier, sort menu
pub(super) fn filter_bar<T: Row>(
    ui: &mut Ui,
    eng: &mut Engine,
    id: &'static str,
    facets: &[T],
    menus: &[Menu],
    sorts: &[(&str, &str)],
) {
    let active_tab = eng.app.active_tab_spec().cloned();
    if let Some(spec) = active_tab.as_ref().filter(|t| !t.rules.is_empty()) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("{} rules:", spec.title))
                    .small()
                    .color(theme::TEXT3),
            );
            let counts = vett_tui::tabs::tab_rule_counts(&eng.app, spec);
            let mut active_rule = eng.app.active_rule;
            let all_on = active_rule.is_none();
            if widgets::action(
                ui,
                if all_on {
                    widgets::Kind::Primary
                } else {
                    widgets::Kind::Ghost
                },
                "All matching",
                "",
            ) {
                active_rule = None;
            }
            for (i, rule) in spec.rules.iter().enumerate() {
                let count = counts.get(i).copied().unwrap_or(0);
                let on = active_rule == Some(i);
                if widgets::action(
                    ui,
                    if on {
                        widgets::Kind::Primary
                    } else {
                        widgets::Kind::Ghost
                    },
                    &format!("{} ({count})", rule.name),
                    "",
                ) {
                    active_rule = Some(i);
                }
            }
            eng.app.active_rule = active_rule;
        });
        ui.add_space(4.0);
    }

    // The tab's own saved query: shown read-only, applied underneath the textbox (which is
    // this tab's extra refinement; editing the saved tab is `E`).
    if let Some(spec) = active_tab.as_ref().filter(|t| !t.query.trim().is_empty()) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("tab:").small().color(theme::TEXT3));
            ui.label(
                RichText::new(&spec.query)
                    .small()
                    .monospace()
                    .color(theme::TEXT2),
            )
            .on_hover_text("This tab's saved query. Press E to edit the tab.");
        });
        ui.add_space(2.0);
    }
    let text = eng.app.host_queries.entry(id).or_default();
    let before = text.clone();
    egui::Frame::new()
        .fill(theme::BG2)
        .stroke(Stroke::new(1.0, theme::LINE))
        .corner_radius(egui::CornerRadius::same(theme::R_WIDGET))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("\u{E30C}").color(theme::TEXT3));
                let w = (ui.available_width() - 40.0).max(160.0);
                ui.add(
                    egui::TextEdit::singleline(text)
                        .hint_text(
                            "Filter: is:open label:bug -author:bot sort:updated  or plain words",
                        )
                        .font(egui::TextStyle::Monospace)
                        .frame(egui::Frame::NONE)
                        .desired_width(w),
                );
                if !text.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("\u{E4F6}").color(theme::TEXT3))
                                .frame(false),
                        )
                        .on_hover_text("Clear filters")
                        .clicked()
                {
                    text.clear();
                }
            });
        });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for m in menus {
            let mut values: Vec<String> = facets
                .iter()
                .flat_map(|r| r.values(m.key))
                .filter(|v| !v.is_empty())
                .collect();
            values.sort_by_key(|v| v.to_lowercase());
            values.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            let active = values.iter().any(|v| query::has(text, m.key, v));
            let label = RichText::new(format!("{} \u{E136}", m.label)).color(if active {
                theme::ACCENT
            } else {
                theme::TEXT2
            });
            ui.menu_button(label, |ui| {
                ui.set_min_width(200.0);
                ui.label(
                    RichText::new(format!("Filter by {}", m.label.to_lowercase()))
                        .small()
                        .color(theme::TEXT3),
                );
                ui.separator();
                if values.is_empty() {
                    widgets::dim(ui, "nothing to filter by");
                }
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for v in &values {
                            let mut on = query::has(text, m.key, v);
                            let n = facets
                                .iter()
                                .filter(|r| {
                                    r.values(m.key).iter().any(|x| x.eq_ignore_ascii_case(v))
                                })
                                .count();
                            if ui.checkbox(&mut on, format!("{v}  ({n})")).clicked() {
                                *text = query::toggle(text, m.key, v);
                            }
                        }
                    });
            });
        }
        if !sorts.is_empty() {
            let q = Query::parse(text);
            ui.menu_button(
                RichText::new("Sort \u{E136}").color(if q.sort.is_some() {
                    theme::ACCENT
                } else {
                    theme::TEXT2
                }),
                |ui| {
                    ui.set_min_width(180.0);
                    if ui.radio(q.sort.is_none(), "Default order").clicked() {
                        *text = query::set(text, "sort", None);
                    }
                    for (label, key) in sorts {
                        let is = q.sort.as_ref().is_some_and(|(k, _)| k == key);
                        if ui.radio(is, *label).clicked() {
                            *text = query::set(text, "sort", Some(key));
                        }
                    }
                    if let Some((k, asc)) = &q.sort {
                        ui.separator();
                        let mut a = *asc;
                        if ui.checkbox(&mut a, "Ascending").clicked() {
                            let v = format!("{k}-{}", if a { "asc" } else { "desc" });
                            *text = query::set(text, "sort", Some(&v));
                        }
                    }
                },
            );
        }
    });
    if *text != before {
        // The list now shown differs: keep the cursor on its row, or snap to a visible one.
        vett_tui::views::refollow(&mut eng.app);
    }
    ui.add_space(4.0);
}

/// Run `f` with list `id`'s textbox query switched off. The filter dropdowns list values from
/// that wider list, so ticking one value does not hide the others from its menu.
pub(super) fn unrefined<R>(
    eng: &mut Engine,
    id: &'static str,
    f: impl FnOnce(&vett_tui::app::App) -> R,
) -> R {
    let saved = eng.app.host_queries.remove(id);
    let out = f(&eng.app);
    if let Some(q) = saved {
        eng.app.host_queries.insert(id, q);
    }
    out
}

pub(super) use vett_api::query::{one, opt};
