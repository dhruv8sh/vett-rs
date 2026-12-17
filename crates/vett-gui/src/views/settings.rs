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
    if vett_tui::views::settings::is_workflows(&eng.app) {
        show_workflows(ui, eng);
        return;
    }
    if vett_tui::captures::is_section(&eng.app) {
        show_bug_reports(ui, eng);
        return;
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

fn show_workflows(ui: &mut Ui, eng: &mut Engine) {
    use vett_tui::workflows::{PreviewMode, WorkflowAction, list_len, perform, selected, sync};

    sync(&mut eng.app);
    let entry = selected(&eng.app);
    let mut edit = eng.app.workflows.edit.take();
    let saved = &eng.app.workflows.saved;
    let full = eng.app.workflows.preview == PreviewMode::Full;
    let cursor = eng
        .app
        .settings
        .sel
        .selected(list_len(&eng.app))
        .unwrap_or(0);
    let current_tabs = eng.app.tab_config.tabs.len();
    let active = eng.app.active_workflow.as_deref();
    let json = eng.app.workflows.preview_json.as_str();
    let is_active =
        matches!(&entry, vett_tui::workflows::Entry::Saved(n) if active == Some(n.as_str()));

    let mut trigger: Option<WorkflowAction> = None;
    let mut pick: Option<usize> = None;
    let mut toggle = false;
    let mut edit_cmd: Option<EditCmd> = None;

    ui.horizontal_top(|ui| {
        if !full {
            ui.allocate_ui_with_layout(
                egui::vec2(280.0, ui.available_height()),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("wf-list")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            workflow_list(ui, saved, cursor, current_tabs, active, &mut pick);
                        });
                },
            );
            ui.add_space(8.0);
        }
        ui.vertical(|ui| {
            let editing = edit.is_some();
            ui.add_enabled_ui(!editing, |ui| {
                workflow_toolbar(ui, &entry, full, is_active, &mut trigger, &mut toggle);
            });
            ui.add_space(4.0);
            if let Some(ed) = edit.as_mut() {
                json_editor(ui, ed, &mut edit_cmd);
            } else {
                ui.horizontal(|ui| {
                    widgets::dim(ui, &format!("JSON — {}", entry.label()));
                    if widgets::button(ui, Kind::Normal, "Edit")
                        .on_hover_text("Edit this workflow's JSON; it is validated when saved")
                        .clicked()
                    {
                        edit_cmd = Some(EditCmd::Start);
                    }
                });
                egui::ScrollArea::both()
                    .id_salt(("wf-json", entry.label().to_string()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut text: &str = json;
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .code_editor()
                                .desired_width(f32::INFINITY),
                        );
                    });
            }
        });
    });

    resolve_edit(eng, &mut edit, edit_cmd, &entry, &mut pick);
    eng.app.workflows.edit = edit;
    if let Some(i) = pick {
        let len = list_len(&eng.app);
        eng.app.settings.sel.set_cursor(i, len);
        sync(&mut eng.app);
        eng.dirty = true;
    }
    if toggle {
        eng.app.workflows.preview = if full {
            PreviewMode::Half
        } else {
            PreviewMode::Full
        };
    }
    if let Some(action) = trigger {
        let fx = perform(&mut eng.app, action);
        eng.dirty = true;
        for e in fx {
            eng.effect(e);
        }
    }
}

/// Applies the editor's command of this frame (start, save, cancel, discard) and holds back a
/// list click that would drop unsaved edits.
fn resolve_edit(
    eng: &mut Engine,
    edit: &mut Option<vett_tui::workflows::JsonEdit>,
    edit_cmd: Option<EditCmd>,
    entry: &vett_tui::workflows::Entry,
    pick: &mut Option<usize>,
) {
    use vett_tui::workflows::{JsonEdit, apply_edited_json};
    let json_now = eng.app.workflows.preview_json.clone();
    match edit_cmd {
        Some(EditCmd::Start) => *edit = Some(JsonEdit::new(entry.clone(), &json_now)),
        Some(EditCmd::Cancel) => *edit = None,
        Some(EditCmd::Save) => {
            if let Some(ed) = edit.as_mut() {
                match apply_edited_json(&mut eng.app, &ed.entry, &ed.buffer) {
                    Ok(summary) => {
                        eng.app.info(summary);
                        *edit = None;
                    }
                    Err(e) => ed.error = Some(e),
                }
                eng.dirty = true;
            }
        }
        Some(EditCmd::DiscardAndPick) => {
            *pick = edit.as_ref().and_then(|ed| ed.pending_pick);
            *edit = None;
        }
        None => {}
    }
    // A row clicked with unsaved edits asks first; with none it just moves.
    if let (Some(ed), Some(i)) = (edit.as_mut(), *pick) {
        if ed.dirty() && !matches!(edit_cmd, Some(EditCmd::DiscardAndPick)) {
            ed.pending_pick = Some(i);
            *pick = None;
        } else {
            *edit = None;
        }
    }
}

/// What the JSON editor asked for this frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditCmd {
    Start,
    Save,
    Cancel,
    DiscardAndPick,
}

/// The editable JSON buffer with live validation, Save and Cancel.
fn json_editor(ui: &mut Ui, ed: &mut vett_tui::workflows::JsonEdit, cmd: &mut Option<EditCmd>) {
    ui.horizontal(|ui| {
        widgets::dim(ui, &format!("Editing JSON — {}", ed.entry.label()));
        let valid = ed.error.is_none();
        let save = ui.add_enabled_ui(valid, |ui| widgets::button(ui, Kind::Primary, "Save"));
        if save.inner.clicked() {
            *cmd = Some(EditCmd::Save);
        }
        if widgets::button(ui, Kind::Normal, "Cancel").clicked() {
            *cmd = Some(EditCmd::Cancel);
        }
    });
    if ed.pending_pick.is_some() {
        ui.horizontal(|ui| {
            ui.colored_label(theme::YELLOW, "Discard your unsaved edits?");
            if widgets::button(ui, Kind::Danger, "Discard").clicked() {
                *cmd = Some(EditCmd::DiscardAndPick);
            }
            if widgets::button(ui, Kind::Normal, "Keep editing").clicked() {
                ed.pending_pick = None;
            }
        });
    }
    match &ed.error {
        Some(e) => ui.colored_label(theme::RED, e),
        None => ui.colored_label(theme::GREEN, "valid"),
    };
    egui::ScrollArea::both()
        .id_salt("wf-json-edit")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let response = ui.add(
                egui::TextEdit::multiline(&mut ed.buffer)
                    .font(egui::TextStyle::Monospace)
                    .code_editor()
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                ed.revalidate();
            }
        });
}

fn workflow_toolbar(
    ui: &mut Ui,
    entry: &vett_tui::workflows::Entry,
    full: bool,
    is_active: bool,
    trigger: &mut Option<vett_tui::workflows::WorkflowAction>,
    toggle: &mut bool,
) {
    use vett_tui::workflows::{Entry, WorkflowAction, WorkflowInputKind};
    let is_current = matches!(entry, Entry::Current);
    ui.horizontal_wrapped(|ui| {
        let switch = ui.add_enabled_ui(!is_current && !is_active, |ui| {
            widgets::button(ui, Kind::Primary, "Switch")
        });
        if switch.inner.clicked() {
            *trigger = Some(WorkflowAction::Switch(entry.label().to_string()));
        }
        let actions = [
            (
                "Save as…",
                WorkflowAction::OpenInput(WorkflowInputKind::SaveAs),
            ),
            ("Copy JSON", WorkflowAction::CopyJson),
            ("Copy link", WorkflowAction::CopyLink),
            (
                "Paste…",
                WorkflowAction::OpenInput(WorkflowInputKind::Paste),
            ),
            (
                "Import…",
                WorkflowAction::OpenInput(WorkflowInputKind::Import),
            ),
            (
                "Export…",
                WorkflowAction::OpenInput(WorkflowInputKind::Export),
            ),
        ];
        for (label, action) in actions {
            if widgets::button(ui, Kind::Normal, label).clicked() {
                *trigger = Some(action);
            }
        }
        let delete = ui.add_enabled_ui(!is_current, |ui| {
            widgets::button(ui, Kind::Danger, "Delete")
        });
        if delete.inner.clicked() {
            *trigger = Some(WorkflowAction::Delete(entry.label().to_string()));
        }
        let label = if full { "Collapse" } else { "Expand" };
        if widgets::button(ui, Kind::Ghost, label).clicked() {
            *toggle = true;
        }
    });
}

fn workflow_list(
    ui: &mut Ui,
    saved: &[vett_tui::workflows::SavedWorkflowSummary],
    cursor: usize,
    current_tabs: usize,
    active: Option<&str>,
    pick: &mut Option<usize>,
) {
    ui.horizontal(|ui| {
        if ui
            .selectable_label(cursor == 0, theme::strong("Current workspace"))
            .clicked()
        {
            *pick = Some(0);
        }
        match active {
            Some(name) => theme::pill(ui, name, theme::GREEN),
            None => theme::pill(ui, "unsaved", theme::YELLOW),
        };
    });
    widgets::dim(ui, &format!("{current_tabs} custom tab(s)"));
    ui.separator();
    if saved.is_empty() {
        widgets::dim(
            ui,
            "No saved profiles yet. Save as… or Paste… to create one.",
        );
        return;
    }
    for (i, w) in saved.iter().enumerate() {
        ui.horizontal(|ui| {
            if ui
                .selectable_label(cursor == i + 1, theme::strong(&w.name))
                .clicked()
            {
                *pick = Some(i + 1);
            }
            if w.tab_count.is_none() {
                theme::pill(ui, "invalid", theme::RED);
            } else if w.active {
                theme::pill(ui, "active", theme::GREEN);
            }
        });
        match w.tab_count {
            Some(n) => widgets::dim(ui, &format!("{n} custom tab(s)")),
            None => widgets::dim(ui, "fails to load; see the JSON preview"),
        }
    }
}

/// Settings › Bug reports: the saved `!` bundles (list left, details and JSON right) with
/// copy / open / delete actions. Reads cached state only.
fn show_bug_reports(ui: &mut Ui, eng: &mut Engine) {
    use vett_tui::captures::{ask_delete, list_len, perform, selected, sync_preview};

    let cursor = eng.app.settings.sel.selected(list_len(&eng.app));
    let mut pick: Option<usize> = None;
    let mut act: Option<char> = None;
    let mut delete = false;
    let chosen = selected(&eng.app).map(|s| s.path.clone());

    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(320.0, ui.available_height()),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("bug-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        bug_list(ui, &eng.app.settings.captures.list, cursor, &mut pick);
                    });
            },
        );
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.add_enabled_ui(chosen.is_some(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (c, label) in [
                        ('c', "Copy path"),
                        ('y', "Copy JSON"),
                        ('m', "Copy for model"),
                        ('o', "Open"),
                        ('r', "Reveal"),
                    ] {
                        if widgets::button(ui, Kind::Normal, label).clicked() {
                            act = Some(c);
                        }
                    }
                    if widgets::button(ui, Kind::Danger, "Delete").clicked() {
                        delete = true;
                    }
                });
            });
            ui.add_space(4.0);
            bug_preview(ui, eng.app.settings.captures.preview.as_ref());
        });
    });

    if let Some(i) = pick {
        let len = list_len(&eng.app);
        eng.app.settings.sel.set_cursor(i, len);
        sync_preview(&mut eng.app);
        eng.dirty = true;
    }
    if let Some(path) = chosen {
        if let Some(c) = act {
            for e in perform(&mut eng.app, c, &path) {
                eng.effect(e);
            }
            eng.dirty = true;
        }
        if delete {
            ask_delete(&mut eng.app, &path);
            eng.dirty = true;
        }
    }
}

fn bug_list(
    ui: &mut Ui,
    list: &[vett_client::trace::CaptureSummary],
    cursor: Option<usize>,
    pick: &mut Option<usize>,
) {
    use vett_client::trace::human_size;
    if list.is_empty() {
        widgets::dim(ui, "No bug reports yet. Press ! to capture one.");
    }
    for (i, c) in list.iter().enumerate() {
        if ui
            .selectable_label(cursor == Some(i), theme::strong(&c.created))
            .clicked()
        {
            *pick = Some(i);
        }
        widgets::dim(
            ui,
            &format!(
                "{} · {} · {} events · {}",
                c.note.as_deref().unwrap_or("(no note)"),
                c.surface,
                c.events,
                human_size(c.size_bytes)
            ),
        );
    }
}

fn bug_preview(ui: &mut Ui, preview: Option<&Result<vett_client::trace::LoadedCapture, String>>) {
    match preview {
        None => widgets::dim(ui, "Select a bug report."),
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(theme::RED));
        }
        Some(Ok(l)) => {
            let s = &l.summary;
            let mut path = s.path.display().to_string();
            ui.add(
                egui::TextEdit::singleline(&mut path)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
            let kinds: Vec<String> = l
                .event_counts
                .iter()
                .map(|(k, n)| format!("{k}={n}"))
                .collect();
            widgets::dim(
                ui,
                &format!(
                    "{} · note: {} · {} · tab {} · {} events ({})",
                    s.created,
                    s.note.as_deref().unwrap_or("-"),
                    s.surface,
                    s.active_tab.as_deref().unwrap_or("-"),
                    s.events,
                    kinds.join(" ")
                ),
            );
            egui::ScrollArea::both()
                .id_salt(("bug-json", s.name.clone()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut text: &str = &l.json;
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .font(egui::TextStyle::Monospace)
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                });
        }
    }
}
