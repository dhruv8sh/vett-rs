//! Settings: every setting of a scope (global, or one project's own), by section, each with
//! the control its kind calls for. Changes go to the daemon as the TUI sends them.

use eframe::egui::{self, RichText, Ui};
use serde_json::Value;
use vett_api::SettingDto;
use vett_tui::effect::Effect;
use vett_tui::views::settings::{SECTIONS, ScopeRef, rows, show_value};

use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind};

pub fn show(ui: &mut Ui, eng: &mut Engine) {
    let scope = eng.app.settings.scope.clone();
    let loaded = eng.app.settings.cache.get(&scope.key()).cloned();
    widgets::page_header(ui, "Settings", &scope.label(), |ui| {
        scope_picker(ui, eng, &scope);
    });
    let mut text = eng.app.settings.filter.text().to_string();
    egui::Frame::new()
        .fill(theme::BG2)
        .stroke(egui::Stroke::new(1.0, theme::LINE))
        .corner_radius(egui::CornerRadius::same(theme::R_WIDGET))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("\u{E30C}").color(theme::TEXT3));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .hint_text("Search every setting by name, value or description")
                        .frame(egui::Frame::NONE)
                        .desired_width(ui.available_width()),
                );
                if r.changed() {
                    eng.app.settings.filter.set_text(&text);
                }
            });
        });
    ui.add_space(8.0);
    if !eng.app.settings.filter.is_active() {
        ui.horizontal_wrapped(|ui| {
            for (i, (_, title)) in SECTIONS.iter().enumerate() {
                if ui
                    .selectable_label(eng.app.settings.section == i, *title)
                    .clicked()
                {
                    vett_tui::views::settings::select_section(&mut eng.app, i);
                }
            }
        });
        ui.add_space(6.0);
    }
    let Some(loaded) = loaded else {
        widgets::loading(ui, "settings");
        return;
    };
    for p in &loaded.problems {
        ui.label(RichText::new(format!("\u{E4E0} {p}")).color(theme::YELLOW));
    }
    let list: Vec<SettingDto> = rows(&eng.app).into_iter().cloned().collect();
    let project = scope.project_id();
    let files = loaded
        .project_root
        .as_ref()
        .and_then(|r| eng.app.settings.files.get(r).cloned());
    if list.is_empty() {
        widgets::empty(
            ui,
            "\u{E270}",
            "No settings match",
            "Clear the search to see every section.",
        );
        return;
    }
    let mut effects = Vec::new();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for s in &list {
                setting(ui, s, &scope, files.as_deref(), &mut |value| {
                    effects.push(match value {
                        Some(value) => Effect::SetSetting {
                            project: project.clone(),
                            key: s.key.clone(),
                            value,
                        },
                        None => Effect::UnsetSetting {
                            project: project.clone(),
                            key: s.key.clone(),
                        },
                    });
                });
                ui.add_space(6.0);
            }
        });
    for e in effects {
        eng.effect(e);
    }
}

fn scope_picker(ui: &mut Ui, eng: &mut Engine, scope: &ScopeRef) {
    let projects: Vec<(String, String)> = eng
        .app
        .settings
        .projects
        .as_ref()
        .or(eng.app.data.projects.as_ref())
        .into_iter()
        .flatten()
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect();
    let mut chosen = None;
    egui::ComboBox::from_id_salt("settings-scope")
        .selected_text(scope.label())
        .width(220.0)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(scope.project.is_none(), "Global")
                .clicked()
            {
                chosen = Some(ScopeRef { project: None });
            }
            for (id, name) in &projects {
                let on = scope.project.as_ref().is_some_and(|(i, _)| i == id);
                if ui.selectable_label(on, format!("Project {name}")).clicked() {
                    chosen = Some(ScopeRef {
                        project: Some((id.clone(), name.clone())),
                    });
                }
            }
        });
    if let Some(c) = chosen {
        let fx = vett_tui::views::settings::choose_scope(&mut eng.app, c);
        for e in fx {
            eng.effect(e);
        }
    }
}

/// Whether `s` is set in this scope (so resetting it means something).
fn own(scope: &ScopeRef, s: &SettingDto) -> bool {
    match (&scope.project, s.source.as_str()) {
        (Some(_), "project") => true,
        (None, "global") => !s.from_config,
        _ => false,
    }
}

/// One setting as a card: name, description, where its value comes from, its control.
/// `send(Some(v))` sets it here, `send(None)` resets it to the inherited value.
fn setting(
    ui: &mut Ui,
    s: &SettingDto,
    scope: &ScopeRef,
    files: Option<&[String]>,
    send: &mut dyn FnMut(Option<Value>),
) {
    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&s.key).monospace().color(theme::TEXT));
            let color = if own(scope, s) {
                theme::ACCENT
            } else {
                theme::TEXT3
            };
            theme::pill(ui, &s.source, color).on_hover_text(format!(
                "Without it here: {} ({})",
                inherited(s),
                s.inherited_source
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if own(scope, s)
                    && widgets::button(ui, Kind::Ghost, "Reset")
                        .on_hover_text(format!("Back to {} ({})", inherited(s), s.inherited_source))
                        .clicked()
                {
                    send(None);
                }
            });
        });
        ui.add(egui::Label::new(RichText::new(&s.description).color(theme::TEXT3)).wrap());
        ui.add_space(4.0);
        control(ui, s, files, send);
        if let Some(h) = &s.default_hint {
            ui.label(RichText::new(h).small().color(theme::TEXT3));
        }
    });
}

fn inherited(s: &SettingDto) -> String {
    match &s.inherited {
        Value::Null => "the default".into(),
        Value::String(t) if t.is_empty() => "the agent's default".into(),
        Value::String(t) => t.clone(),
        v => v.to_string(),
    }
}

#[allow(clippy::too_many_lines)] // one control per kind
fn control(
    ui: &mut Ui,
    s: &SettingDto,
    files: Option<&[String]>,
    send: &mut dyn FnMut(Option<Value>),
) {
    let buf_id = egui::Id::unique(("setting-edit", &s.key));
    match s.kind.as_str() {
        "bool" => {
            let mut on = s.as_bool().unwrap_or(false);
            let label = if on { "On" } else { "Off" };
            if ui.checkbox(&mut on, label).changed() {
                send(Some(Value::Bool(on)));
            }
        }
        "enum" => {
            let shown = |c: &str| {
                if c.is_empty() {
                    "agent's default".to_string()
                } else {
                    c.to_string()
                }
            };
            let cur = s.value.as_str().unwrap_or("");
            egui::ComboBox::from_id_salt(("setting-enum", &s.key))
                .selected_text(shown(cur))
                .width(220.0)
                .show_ui(ui, |ui| {
                    for c in &s.choices {
                        if ui.selectable_label(c == cur, shown(c)).clicked() && c != cur {
                            send(Some(Value::from(c.as_str())));
                        }
                    }
                });
        }
        "int" => {
            let mut v: i64 = ui
                .data(|d| d.get_temp(buf_id))
                .unwrap_or_else(|| s.as_i64().unwrap_or_default());
            let mut drag = egui::DragValue::new(&mut v);
            if let (Some(lo), Some(hi)) = (s.min, s.max) {
                drag = drag.range(lo..=hi);
            }
            let r = ui.add(drag);
            if r.changed() {
                ui.data_mut(|d| d.insert_temp(buf_id, v));
            }
            if (r.drag_stopped() || r.lost_focus()) && Some(v) != s.as_i64() {
                send(Some(Value::from(v)));
                ui.data_mut(|d| d.remove::<i64>(buf_id));
            }
            if let (Some(lo), Some(hi)) = (s.min, s.max) {
                widgets::dim(ui, &format!("{lo} – {hi}"));
            }
        }
        "files" => {
            let mut list = s.files();
            let mut changed = false;
            let n = list.len();
            for i in 0..n {
                ui.horizontal(|ui| {
                    widgets::mono(ui, &list[i]);
                    let small = |ui: &mut Ui, g: &str, tip: &str| {
                        ui.add(egui::Button::new(RichText::new(g).color(theme::TEXT3)).frame(false))
                            .on_hover_text(tip)
                            .clicked()
                    };
                    if i > 0 && small(ui, "\u{E08E}", "Move up") {
                        list.swap(i, i - 1);
                        changed = true;
                    }
                    if i + 1 < n && small(ui, "\u{E03E}", "Move down") {
                        list.swap(i, i + 1);
                        changed = true;
                    }
                    if small(ui, "\u{E4F6}", "Remove") {
                        list.remove(i);
                        changed = true;
                    }
                });
                if changed {
                    break;
                }
            }
            if list.is_empty() {
                widgets::dim(ui, "no files");
            }
            let mut add: String = ui.data(|d| d.get_temp(buf_id)).unwrap_or_default();
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut add)
                        .hint_text("Add a file")
                        .desired_width(260.0),
                );
                if r.changed() {
                    ui.data_mut(|d| d.insert_temp(buf_id, add.clone()));
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Add").clicked() || enter) && !add.trim().is_empty() {
                    list.push(add.trim().to_string());
                    changed = true;
                    ui.data_mut(|d| d.remove::<String>(buf_id));
                }
            });
            if let Some(entries) = files.filter(|_| !add.trim().is_empty()) {
                let q = add.trim().to_lowercase();
                for e in entries
                    .iter()
                    .filter(|e| e.to_lowercase().contains(&q))
                    .take(6)
                {
                    if ui
                        .selectable_label(false, RichText::new(e).monospace().small())
                        .clicked()
                    {
                        list.push(e.clone());
                        changed = true;
                        ui.data_mut(|d| d.remove::<String>(buf_id));
                    }
                }
            }
            if changed {
                send(Some(Value::from(list)));
            }
        }
        _ => {
            let current = match &s.value {
                Value::Null => String::new(),
                Value::String(t) => t.clone(),
                v => v.to_string(),
            };
            let mut text: String = ui
                .data(|d| d.get_temp(buf_id))
                .unwrap_or_else(|| current.clone());
            let dirty = text != current;
            ui.horizontal(|ui| {
                let hint = s.default_hint.clone().unwrap_or_else(|| show_value(s));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .hint_text(hint)
                        .font(if s.kind == "command" {
                            egui::TextStyle::Monospace
                        } else {
                            egui::TextStyle::Body
                        })
                        .desired_width((ui.available_width() - 140.0).max(160.0)),
                );
                if r.changed() {
                    ui.data_mut(|d| d.insert_temp(buf_id, text.clone()));
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if dirty || text != current {
                    if widgets::button(ui, Kind::Primary, "Save").clicked() || enter {
                        let t = text.trim();
                        send(if t.is_empty() && s.kind == "command" {
                            None
                        } else {
                            Some(Value::from(t))
                        });
                        ui.data_mut(|d| d.remove::<String>(buf_id));
                    }
                    if widgets::button(ui, Kind::Ghost, "Undo").clicked() {
                        ui.data_mut(|d| d.remove::<String>(buf_id));
                    }
                }
            });
        }
    }
}
