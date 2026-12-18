//! The TUI's dialogs as native forms. Each form edits the TUI's own dialog state (a copy,
//! written back when it changed); buttons that submit, confirm or open a sub-picker press
//! the key the TUI expects, so validation, effects and follow-up dialogs stay the TUI's.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use eframe::egui::{self, RichText, Stroke, Ui};
use vett_api::REVIEW_EFFORTS;
use vett_launch::{EFFORTS, Mode};
use vett_tui::app::Modal;
use vett_tui::msg::Msg;
use vett_tui::views::author::{self, AuthorForm};
use vett_tui::views::launch::{self, FilePicker, LaunchForm};
use vett_tui::views::new_task::{BaseMode, NewTaskForm};
use vett_tui::views::review_start::{Preview, ReviewStartForm};
use vett_tui::widgets::who::Who;
use vett_tui::widgets::{ChecklistPicker, InputDialog};

use crate::engine::Engine;
use crate::theme;
use crate::widgets::{self, Kind};

/// Keys a dialog asks to press once its edits are written back.
type Keys = Vec<KeyEvent>;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ch(c: char) -> KeyEvent {
    key(KeyCode::Char(c))
}

/// Draws the open dialog, if any. True when one is open.
pub fn show(ctx: &egui::Context, eng: &mut Engine) -> bool {
    let Some(mut modal) = eng.app.modal.clone() else {
        return false;
    };
    let before = modal.clone();
    let projects: Vec<String> = eng
        .app
        .data
        .projects
        .iter()
        .flatten()
        .map(|p| p.name.clone())
        .collect();
    let view_keys = vett_tui::views::keys(&eng.app);
    let mut keys = Keys::new();
    let width = match &modal {
        Modal::Launch(_) | Modal::Author(_) | Modal::Help(_) => 640.0,
        Modal::ReviewStart(_) | Modal::NewTask(_) => 560.0,
        _ => 480.0,
    };
    let max_h = ctx.content_rect().height() * 0.86;
    egui::Modal::new(egui::Id::unique("vett-dialog"))
        .frame(
            egui::Frame::new()
                .fill(theme::BG1)
                .stroke(Stroke::new(1.0, theme::LINE_HI))
                .corner_radius(egui::CornerRadius::same(theme::R_CARD))
                .inner_margin(egui::Margin::same(20)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            egui::ScrollArea::vertical()
                .max_height(max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| match &mut modal {
                    Modal::Help(_) => help(ui, view_keys, &mut keys),
                    Modal::Confirm {
                        dialog,
                        on_no,
                        on_alt,
                        ..
                    } => confirm(ui, dialog, on_no.is_some(), on_alt.is_some(), &mut keys),
                    Modal::Picker { picker, .. } => {
                        heading(ui, &picker.title, "");
                        let n = picker.options.len();
                        let cur = picker.selection.selected(n);
                        for (i, o) in picker.options.iter().enumerate() {
                            let r = ui.selectable_label(cur == Some(i), o);
                            if r.clicked() {
                                picker.selection.set_cursor(i, n);
                            }
                            if r.double_clicked() {
                                keys.push(key(KeyCode::Enter));
                            }
                        }
                        footer(ui, &mut keys, "Choose", Kind::Primary, key(KeyCode::Enter));
                    }
                    Modal::CaptureSaved(d) => capture_saved(ui, d, &mut keys),
                    Modal::Notice(n) => {
                        heading(ui, &n.title, "");
                        lines(ui, &n.lines);
                        footer_only(ui, &mut keys, "OK", key(KeyCode::Enter));
                    }
                    Modal::Input { dialog, .. }
                    | Modal::GraphInput { dialog, .. }
                    | Modal::LinkInput { dialog, .. }
                    | Modal::CaptureInput(dialog)
                    | Modal::WorkflowInput { dialog, .. } => {
                        input(ui, dialog, &mut keys);
                    }
                    Modal::SaveTabForm(form) => save_tab_form(ui, form, eng.app.view, &mut keys),
                    Modal::LabelPicker { picker, .. }
                    | Modal::FocusProjects(picker)
                    | Modal::TabQueryPicker { picker, .. }
                    | Modal::TabRepoPicker { picker, .. } => {
                        checklist(ui, picker, &mut keys);
                    }
                    Modal::Launch(f) => launch_form(ui, f, &mut keys),
                    Modal::ReviewStart(f) => review_start(ui, f, &mut keys),
                    Modal::NewTask(f) => new_task(ui, f, &projects, &mut keys),
                    Modal::Author(f) => author_form(ui, f, &mut keys),
                });
        });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && keys.is_empty() {
        keys.push(key(KeyCode::Esc));
    }
    if modal != before {
        eng.app.modal = Some(modal);
        eng.dirty = true;
    }
    for k in keys {
        eng.send(Msg::Key(k));
    }
    true
}

fn heading(ui: &mut Ui, title: &str, sub: &str) {
    ui.label(theme::strong(title).size(17.0));
    if !sub.is_empty() {
        ui.label(RichText::new(sub).color(theme::TEXT3));
    }
    ui.add_space(10.0);
}

fn lines(ui: &mut Ui, lines: &[String]) {
    for l in lines {
        ui.add(egui::Label::new(RichText::new(l).color(theme::TEXT2)).wrap());
    }
}

fn label(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(text)
            .small()
            .color(theme::TEXT3)
            .family(theme::bold()),
    );
}

/// Cancel and one main button, right-aligned.
fn footer(ui: &mut Ui, keys: &mut Keys, main: &str, kind: Kind, k: KeyEvent) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::button(ui, kind, main).clicked() {
                keys.push(k);
            }
            if widgets::button(ui, Kind::Ghost, "Cancel").clicked() {
                keys.push(key(KeyCode::Esc));
            }
        });
    });
}

fn footer_only(ui: &mut Ui, keys: &mut Keys, main: &str, k: KeyEvent) {
    ui.add_space(14.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if widgets::button(ui, Kind::Primary, main).clicked() {
            keys.push(k);
        }
    });
}

/// A row of toggle buttons; returns the index clicked.
fn segmented(ui: &mut Ui, options: &[&str], current: Option<usize>) -> Option<usize> {
    let mut out = None;
    ui.horizontal_wrapped(|ui| {
        for (i, o) in options.iter().enumerate() {
            if ui.selectable_label(current == Some(i), *o).clicked() {
                out = Some(i);
            }
        }
    });
    out
}

/// A single-line text box over an `Option<String>` (empty: `None`). True when changed.
fn opt_text(ui: &mut Ui, value: &mut Option<String>, hint: &str) -> bool {
    let mut s = value.clone().unwrap_or_default();
    let r = ui.add(
        egui::TextEdit::singleline(&mut s)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
    if r.changed() {
        let t = s.trim().to_string();
        *value = (!t.is_empty()).then_some(t);
        return true;
    }
    false
}

fn help(ui: &mut Ui, view_keys: (&str, &[(&str, &str)]), keys: &mut Keys) {
    heading(ui, "Keyboard shortcuts", "Every action also has a button.");
    let grid = |ui: &mut Ui, id: &str, rows: &[(&str, &str)]| {
        egui::Grid::new(id)
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                for (k, d) in rows {
                    ui.label(RichText::new(*k).monospace().color(theme::ACCENT));
                    ui.label(RichText::new(*d).color(theme::TEXT2));
                    ui.end_row();
                }
            });
    };
    label(ui, "GLOBAL");
    grid(ui, "help-global", vett_tui::ui::GLOBAL_KEYS);
    let (title, rows) = view_keys;
    if !rows.is_empty() {
        label(ui, &title.to_uppercase());
        grid(ui, "help-view", rows);
    }
    footer_only(ui, keys, "Close", key(KeyCode::Esc));
}

fn capture_saved(ui: &mut Ui, d: &mut vett_tui::captures::SavedDialog, keys: &mut Keys) {
    if d.deleting {
        confirm(ui, &mut d.dialog, false, false, keys);
        return;
    }
    heading(
        ui,
        &d.dialog.title,
        "Path (copied to the clipboard when saved)",
    );
    let mut path = d.path.display().to_string();
    ui.add(
        egui::TextEdit::multiline(&mut path)
            .font(egui::TextStyle::Monospace)
            .desired_rows(2)
            .desired_width(f32::INFINITY),
    );
    ui.add_space(6.0);
    lines(ui, &d.info);
    ui.add_space(14.0);
    ui.horizontal_wrapped(|ui| {
        for (c, label, kind) in [
            ('c', "Copy path", Kind::Primary),
            ('y', "Copy JSON", Kind::Normal),
            ('m', "Copy for model", Kind::Normal),
            ('o', "Open", Kind::Normal),
            ('r', "Reveal", Kind::Normal),
            ('b', "Browse all", Kind::Normal),
        ] {
            if widgets::button(ui, kind, label).clicked() {
                keys.push(ch(c));
            }
        }
        if widgets::button(ui, Kind::Ghost, "Close").clicked() {
            keys.push(key(KeyCode::Esc));
        }
    });
}

fn confirm(
    ui: &mut Ui,
    d: &mut vett_tui::widgets::ConfirmDialog,
    has_no: bool,
    has_alt: bool,
    keys: &mut Keys,
) {
    heading(ui, &d.title, "");
    lines(ui, &d.lines);
    ui.add_space(14.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let danger = d.key_label.contains("delete")
            || d.key_label.contains("remove")
            || d.key_label.contains("discard")
            || d.title.to_lowercase().contains("delete");
        let main = if danger { Kind::Danger } else { Kind::Primary };
        if widgets::button(ui, main, &capital(&d.key_label)).clicked() {
            keys.push(ch(d.key));
        }
        if let (true, Some((c, l))) = (has_alt, &d.alt)
            && widgets::button(ui, Kind::Normal, &capital(l)).clicked()
        {
            keys.push(ch(*c));
        }
        for (c, l) in &d.extras {
            if widgets::button(ui, Kind::Normal, &capital(l)).clicked() {
                keys.push(ch(*c));
            }
        }
        if has_no {
            let l = d.no_label.clone().unwrap_or_else(|| "no".into());
            if widgets::button(ui, Kind::Normal, &capital(&l)).clicked() {
                keys.push(ch('n'));
            }
        }
        let esc = d.esc_label.clone().unwrap_or_else(|| "cancel".into());
        if widgets::button(ui, Kind::Ghost, &capital(&esc)).clicked() {
            keys.push(key(KeyCode::Esc));
        }
    });
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn text_field_row(
    ui: &mut Ui,
    field: &mut vett_tui::widgets::TextField,
    focused: &mut usize,
    idx: usize,
) {
    label(ui, &field.label.to_uppercase());
    let mut v = field.value().to_string();
    let r = ui.add(
        egui::TextEdit::singleline(&mut v)
            .hint_text(field.hint.clone())
            .desired_width(f32::INFINITY),
    );
    if r.changed() {
        field.set_value(&v);
    }
    if r.gained_focus() {
        *focused = idx;
    }
}

fn save_tab_form(
    ui: &mut Ui,
    form: &mut vett_tui::tabs::SaveTabForm,
    active_view: vett_tui::app::ViewId,
    keys: &mut Keys,
) {
    use vett_tui::tabs::{TabScope, query_presets, to_view};
    let title = match (&form.editing_id, form.title.value().trim()) {
        (Some(_), name) if !name.is_empty() => format!("Edit custom tab '{name}'"),
        (Some(id), _) => format!("Edit custom tab '{id}'"),
        (None, _) => "Save custom tab".to_string(),
    };
    heading(ui, &title, "");
    text_field_row(ui, &mut form.title, &mut form.focus, 0);
    text_field_row(ui, &mut form.position, &mut form.focus, 1);

    label(ui, "SCOPE");
    if let Some(i) = segmented(
        ui,
        &["general", "focused", "pick repos…"],
        Some(form.scope.index()),
    ) {
        form.focus = 2;
        form.error = None;
        form.scope = match i {
            0 => TabScope::General,
            1 => TabScope::Focused,
            _ => TabScope::Repos,
        };
    }
    ui.horizontal(|ui| {
        widgets::dim(ui, &form.scope_detail());
        if form.scope == TabScope::Repos
            && widgets::button(ui, Kind::Normal, "Choose repos…").clicked()
        {
            form.focus = 2;
            keys.push(ch('p'));
        }
    });

    text_field_row(ui, &mut form.query, &mut form.focus, 3);
    let base_view = form.base_view.map_or(active_view, to_view);
    if !query_presets(base_view).is_empty() {
        ui.horizontal(|ui| {
            if widgets::button(ui, Kind::Normal, "Pick filters…").clicked() {
                form.focus = 3;
                keys.push(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
            }
        });
    }
    text_field_row(ui, &mut form.shortcut, &mut form.focus, 4);

    if let Some(e) = &form.error {
        ui.add_space(6.0);
        ui.label(RichText::new(e).color(theme::RED));
    }
    let submit = capital(&form.submit);
    if form.editing_id.is_some() {
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if widgets::button(ui, Kind::Danger, "Delete tab").clicked() {
                keys.push(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Primary, &submit).clicked() {
                    keys.push(key(KeyCode::Enter));
                }
                if widgets::button(ui, Kind::Ghost, "Cancel").clicked() {
                    keys.push(key(KeyCode::Esc));
                }
            });
        });
    } else {
        footer(ui, keys, &submit, Kind::Primary, key(KeyCode::Enter));
    }
}

fn input(ui: &mut Ui, d: &mut InputDialog, keys: &mut Keys) {
    heading(ui, &d.title, "");
    for (i, f) in d.fields.iter_mut().enumerate() {
        label(ui, &f.label.to_uppercase());
        let mut v = f.value().to_string();
        let multiline = f.label.to_lowercase().contains("description");
        let edit = if multiline {
            egui::TextEdit::multiline(&mut v).desired_rows(4)
        } else {
            egui::TextEdit::singleline(&mut v)
        };
        let r = ui.add(edit.hint_text(f.hint.clone()).desired_width(f32::INFINITY));
        if r.changed() {
            f.set_value(&v);
        }
        if r.gained_focus() {
            d.focus = i;
        }
    }
    if let Some(e) = &d.error {
        ui.add_space(6.0);
        ui.label(RichText::new(e).color(theme::RED));
    }
    let submit = capital(&d.submit);
    footer(ui, keys, &submit, Kind::Primary, key(KeyCode::Enter));
}

fn checklist(ui: &mut Ui, p: &mut ChecklistPicker, keys: &mut Keys) {
    heading(ui, &p.title, "Tick any number.");
    let keys_of: Vec<(String, String, String)> = p
        .items
        .iter()
        .map(|i| (i.key.clone(), i.text.clone(), i.detail.clone()))
        .collect();
    for (k, text, detail) in keys_of {
        let mut on = p.selection.is_checked(&k);
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, text).changed() {
                p.selection.toggle(&k);
            }
            if !detail.is_empty() {
                widgets::dim(ui, &detail);
            }
        });
    }
    footer(ui, keys, "Apply", Kind::Primary, key(KeyCode::Enter));
}

/// The worktree/project file picker shared by the launch and review forms.
fn file_picker(ui: &mut Ui, picker: &mut FilePicker, rows: &[String], keys: &mut Keys) {
    heading(ui, "Attach files", "Files give the agent context.");
    let r = ui.add(
        egui::TextEdit::singleline(&mut picker.query)
            .hint_text("Search files")
            .desired_width(f32::INFINITY),
    );
    if r.changed() {
        picker.cursor = 0;
    }
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt("file-picker")
        .max_height(320.0)
        .show(ui, |ui| {
            if rows.is_empty() {
                widgets::dim(ui, "no file matches");
            }
            for (i, row) in rows.iter().enumerate() {
                let mut on = picker.checked.contains(row);
                if ui
                    .checkbox(&mut on, RichText::new(row).monospace())
                    .changed()
                {
                    picker.cursor = i;
                    match picker.checked.iter().position(|c| c == row) {
                        Some(j) => {
                            picker.checked.remove(j);
                        }
                        None => picker.checked.push(row.clone()),
                    }
                }
            }
        });
    let n = picker.checked.len();
    let main = if n == 0 {
        "Attach".to_string()
    } else {
        format!("Attach {n}")
    };
    footer(ui, keys, &main, Kind::Primary, key(KeyCode::Enter));
}

/// The profile/persona list of a [`Who`] whose picker is open.
fn who_picker(ui: &mut Ui, who: &mut Who, keys: &mut Keys) {
    heading(ui, "Profile or persona", "What the agent starts with.");
    let cur = who.picker;
    for (i, e) in who.entries().iter().enumerate() {
        ui.horizontal(|ui| {
            let text = if e.error.is_some() {
                RichText::new(&e.label).color(theme::TEXT3)
            } else {
                RichText::new(&e.label)
            };
            let r = ui.selectable_label(cur == Some(i), text);
            if r.clicked() {
                who.picker = Some(i);
            }
            if r.double_clicked() {
                keys.push(key(KeyCode::Enter));
            }
            if let Some(err) = &e.error {
                ui.label(RichText::new(err).small().color(theme::RED));
            }
        });
    }
    footer(ui, keys, "Choose", Kind::Primary, key(KeyCode::Enter));
}

fn context_list(ui: &mut Ui, items: &[vett_api::ContextItemDto]) -> Option<usize> {
    let mut remove = None;
    if items.is_empty() {
        widgets::dim(ui, "none");
    }
    for (i, it) in items.iter().enumerate() {
        ui.horizontal(|ui| {
            widgets::mono(ui, &it.path);
            theme::pill(ui, &it.origin, theme::TEXT3);
            if ui
                .add(egui::Button::new(RichText::new("\u{E4F6}").color(theme::TEXT3)).frame(false))
                .on_hover_text("remove")
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    remove
}

#[allow(clippy::too_many_lines)] // stages, sub-pickers and seven fields
fn launch_form(ui: &mut Ui, f: &mut LaunchForm, keys: &mut Keys) {
    use launch::{Field, Plan, Stage};
    match f.stage.clone() {
        Stage::Confirm => {
            heading(ui, &format!("Launch {}?", f.slug), &f.worktree);
            widgets::kv_text(ui, "who", &f.who.label());
            widgets::kv_text(ui, "mode", f.mode.as_str());
            widgets::kv_text(ui, "effort", f.effort.unwrap_or("default"));
            widgets::kv_text(ui, "launcher", &f.launcher);
            if f.mode.is_bypass() {
                ui.label(
                    RichText::new("bypassPermissions runs ANY command without asking.")
                        .color(theme::RED),
                );
            }
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Primary, "\u{E3D0} Launch").clicked() {
                    keys.push(ch('y'));
                }
                if widgets::button(ui, Kind::Ghost, "Back").clicked() {
                    keys.push(ch('n'));
                }
            });
            return;
        }
        Stage::Bypass { mut typed } => {
            heading(
                ui,
                "Run without permission checks?",
                "Type yes to launch with bypassPermissions.",
            );
            if ui
                .add(egui::TextEdit::singleline(&mut typed).hint_text("yes"))
                .changed()
            {
                f.stage = Stage::Bypass {
                    typed: typed.clone(),
                };
            }
            let ok = typed.trim() == "yes";
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        ok,
                        egui::Button::new(RichText::new("Launch").color(theme::RED)),
                    )
                    .clicked()
                {
                    keys.push(key(KeyCode::Enter));
                }
                if widgets::button(ui, Kind::Ghost, "Back").clicked() {
                    keys.push(key(KeyCode::Esc));
                }
            });
            return;
        }
        Stage::Edit => {}
    }
    if f.picker.is_some() {
        let rows: Vec<String> = f.picker_rows().into_iter().map(str::to_string).collect();
        if let Some(p) = f.picker.as_mut() {
            file_picker(ui, p, &rows, keys);
        }
        return;
    }
    if f.who.picker.is_some() {
        who_picker(ui, &mut f.who, keys);
        return;
    }
    heading(
        ui,
        &format!("Launch an agent on {}", f.slug),
        &format!("{} · {}", f.project, f.worktree),
    );
    label(ui, "PROMPT");
    let r = ui.add(
        egui::TextEdit::multiline(&mut f.prompt)
            .hint_text("What should the agent do? (@path attaches a file)")
            .desired_rows(5)
            .desired_width(f32::INFINITY),
    );
    if r.changed() {
        f.ac_dismissed = true;
    }
    label(ui, "PROFILE / PERSONA");
    ui.horizontal(|ui| {
        if ui.button(format!("{}  \u{E136}", f.who.label())).clicked() {
            f.focus = Field::Who;
            keys.push(key(KeyCode::Enter));
        }
        match &f.plan {
            Plan::Pending => {
                ui.spinner();
                widgets::dim(ui, "resolving…");
            }
            Plan::Ready { profile: Some(p) } => widgets::dim(ui, &format!("profile {p}")),
            Plan::Ready { profile: None } => {}
            Plan::Failed(e) => {
                ui.label(RichText::new(e).color(theme::RED));
            }
        }
    });
    if let Some(p) = &f.persona {
        ui.add(egui::Label::new(RichText::new(p).small().color(theme::TEXT3)).truncate());
    }
    label(ui, "MODEL");
    if opt_text(ui, &mut f.model, "agent's default") {
        f.touched.model = true;
    }
    label(ui, "EFFORT");
    let mut efforts = vec!["default"];
    efforts.extend(EFFORTS);
    let cur = f.effort.map_or(Some(0), |e| {
        EFFORTS.iter().position(|x| *x == e).map(|i| i + 1)
    });
    if let Some(i) = segmented(ui, &efforts, cur) {
        f.effort = (i > 0).then(|| EFFORTS[i - 1]);
        f.touched.effort = true;
    }
    label(ui, "PERMISSIONS");
    let modes: Vec<&str> = Mode::ALL.iter().map(|m| m.as_str()).collect();
    let cur = Mode::ALL.iter().position(|m| *m == f.mode);
    if let Some(i) = segmented(ui, &modes, cur) {
        f.mode = Mode::ALL[i];
        f.touched.mode = true;
    }
    ui.label(
        RichText::new(f.mode.describe())
            .small()
            .color(if f.mode.is_bypass() {
                theme::RED
            } else {
                theme::TEXT3
            }),
    );
    label(ui, "LAUNCHER");
    let reg = vett_launch::launchers::default_registry();
    let ids: Vec<String> = reg.list().iter().map(|l| l.id().to_string()).collect();
    let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    let cur = ids.iter().position(|i| *i == f.launcher);
    if let Some(i) = segmented(ui, &id_refs, cur) {
        f.launcher.clone_from(&ids[i]);
        f.touched.launcher = true;
        if !f.touched.open_at_root {
            f.open_at_root = f.launcher.starts_with("vscode") && f.default_vscode_at_root;
        }
    }
    if f.launcher.starts_with("vscode")
        && ui
            .checkbox(&mut f.open_at_root, "Open VS Code at the project root")
            .changed()
    {
        f.touched.open_at_root = true;
    }
    label(ui, "CONTEXT FILES");
    if let Some(i) = context_list(ui, &f.rows()) {
        f.focus = Field::Files;
        f.file_cursor = i;
        keys.push(ch('x'));
    }
    if ui.button("\u{E3D4} Attach files…").clicked() {
        keys.push(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
    }
    let ready = !matches!(f.plan, Plan::Pending);
    ui.add_space(14.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let r = ui.add_enabled(
            ready,
            egui::Button::new(theme::strong("\u{E3D0} Launch").color(theme::ON_ACCENT))
                .fill(theme::ACCENT)
                .min_size(egui::vec2(0.0, 28.0)),
        );
        if r.clicked() {
            f.focus = Field::Prompt;
            f.ac_dismissed = true;
            keys.push(key(KeyCode::Enter));
        }
        if widgets::button(ui, Kind::Ghost, "Cancel").clicked() {
            keys.push(key(KeyCode::Esc));
        }
    });
}

fn review_start(ui: &mut Ui, f: &mut ReviewStartForm, keys: &mut Keys) {
    use vett_tui::views::review_start::Row;
    if f.picker.is_some() {
        let rows: Vec<String> = f.picker_rows().into_iter().map(str::to_string).collect();
        if let Some(p) = f.picker.as_mut() {
            file_picker(ui, p, &rows, keys);
        }
        return;
    }
    if let Some(who) = f.who.as_mut().filter(|w| w.picker.is_some()) {
        who_picker(ui, who, keys);
        return;
    }
    heading(
        ui,
        &f.title,
        "An agent reviews and drafts comments; you post them.",
    );
    for pr in &f.prs {
        widgets::mono(ui, &format!("{}#{}", pr.project, pr.number));
    }
    label(ui, "EFFORT");
    if let Some(i) = segmented(ui, REVIEW_EFFORTS, Some(f.shown_effort())) {
        f.effort = i;
        f.effort_touched = true;
    }
    label(ui, "PROFILE / PERSONA");
    match &f.who {
        Some(who) => {
            if ui.button(format!("{}  \u{E136}", who.label())).clicked() {
                f.focus = Row::Who;
                keys.push(key(KeyCode::Enter));
            }
        }
        None => widgets::dim(
            ui,
            "pull requests of several projects: each uses its defaults",
        ),
    }
    label(ui, "MODEL");
    opt_text(ui, &mut f.model, "agent's default");
    label(ui, "CONTEXT");
    match &f.preview {
        Preview::Pending => {
            ui.spinner();
        }
        Preview::Failed(e) => {
            ui.label(RichText::new(e).color(theme::RED));
        }
        Preview::None | Preview::Ready(_) => {}
    }
    if let Some(i) = context_list(ui, &f.items()) {
        f.focus = Row::Context;
        f.ctx_cursor = i;
        keys.push(ch('x'));
    }
    if f.who.is_some() && ui.button("\u{E3D4} Attach files…").clicked() {
        f.focus = Row::Context;
        keys.push(ch('a'));
    }
    ui.add_space(14.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if widgets::button(ui, Kind::Primary, "Start review").clicked() {
            f.focus = Row::Effort;
            keys.push(key(KeyCode::Enter));
        }
        if widgets::button(ui, Kind::Ghost, "Cancel").clicked() {
            keys.push(key(KeyCode::Esc));
        }
    });
}

const PRIORITIES: [&str; 4] = ["urgent", "high", "normal", "low"];

fn new_task(ui: &mut Ui, f: &mut NewTaskForm, projects: &[String], keys: &mut Keys) {
    heading(
        ui,
        "New task",
        "A branch and a worktree for one piece of work.",
    );
    if let Some(from) = &f.from {
        widgets::kv_text(ui, "from", from);
    }
    label(ui, "NAME");
    ui.add(
        egui::TextEdit::singleline(&mut f.name)
            .hint_text("What is it?")
            .desired_width(f32::INFINITY),
    );
    label(ui, "PROJECT");
    let shown = if f.project.is_empty() {
        "this directory's project".to_string()
    } else {
        f.project.clone()
    };
    egui::ComboBox::from_id_salt("nt-project")
        .selected_text(shown)
        .width(260.0)
        .show_ui(ui, |ui| {
            for p in projects {
                if ui.selectable_label(f.project == *p, p).clicked() {
                    f.project.clone_from(p);
                }
            }
        });
    label(ui, "BASE BRANCH");
    let mut options = vec!["project default", "agent picks", "typed"];
    if f.pr.is_some() {
        options.push("pull request head");
    }
    let cur = match f.base_mode {
        BaseMode::Default => 0,
        BaseMode::Auto => 1,
        BaseMode::Typed => 2,
        BaseMode::PullRequest => 3,
    };
    match segmented(ui, &options, Some(cur)) {
        Some(0) => {
            f.base_mode = BaseMode::Default;
            f.suggesting = None;
        }
        Some(1) if cur != 1 => {
            f.base_mode = BaseMode::Default;
            f.suggesting = None;
            f.focus = 2;
            keys.push(ch(' '));
        }
        Some(2) => {
            f.base_mode = BaseMode::Typed;
            f.suggesting = None;
        }
        Some(3) => {
            f.base_mode = BaseMode::PullRequest;
            f.suggesting = None;
        }
        _ => {}
    }
    match f.base_mode {
        BaseMode::Typed => {
            ui.add(egui::TextEdit::singleline(&mut f.base).hint_text("branch name"));
        }
        BaseMode::Auto if f.suggesting.is_some() => {
            ui.horizontal(|ui| {
                ui.spinner();
                widgets::dim(ui, "the agent is picking a base…");
            });
        }
        BaseMode::Auto => {
            widgets::mono(ui, &f.base);
        }
        _ => {}
    }
    if let Some(r) = &f.reason {
        ui.label(RichText::new(r).small().color(theme::TEXT3));
    }
    label(ui, "PRIORITY");
    if let Some(i) = segmented(
        ui,
        &PRIORITIES,
        PRIORITIES.iter().position(|p| *p == f.priority),
    ) {
        f.priority = PRIORITIES[i].to_string();
    }
    ui.add_space(6.0);
    ui.checkbox(&mut f.launch, "Launch an agent when it's created");
    footer(ui, keys, "Create task", Kind::Primary, key(KeyCode::Enter));
}

#[allow(clippy::too_many_lines)] // five stages, two kinds
fn author_form(ui: &mut Ui, f: &mut AuthorForm, keys: &mut Keys) {
    use author::{Kind as AK, Stage};
    let noun = if matches!(f.kind, AK::Pr { .. }) {
        "pull request"
    } else {
        "issue"
    };
    match f.stage.clone() {
        Stage::Describe => {
            heading(
                ui,
                "New issue",
                "Describe it roughly and an agent drafts it, or leave this empty to write it yourself.",
            );
            ui.add(
                egui::TextEdit::multiline(&mut f.description)
                    .desired_rows(6)
                    .desired_width(f32::INFINITY),
            );
            let main = if f.description.trim().is_empty() {
                "Write it myself"
            } else {
                "Draft with agent"
            };
            footer(ui, keys, main, Kind::Primary, key(KeyCode::Enter));
        }
        Stage::Drafting(_) | Stage::Creating(_) => {
            let drafting = matches!(f.stage, Stage::Drafting(_));
            heading(
                ui,
                if drafting {
                    "Drafting…"
                } else {
                    "Creating…"
                },
                "",
            );
            ui.spinner();
            if drafting {
                footer_only(ui, keys, "Stop waiting", key(KeyCode::Esc));
            }
        }
        Stage::Confirm => {
            heading(ui, &format!("Create this {noun}?"), &f.title);
            widgets::md(ui, &f.body);
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Primary, "Create").clicked() {
                    keys.push(ch('y'));
                }
                if widgets::button(ui, Kind::Ghost, "Back").clicked() {
                    keys.push(ch('n'));
                }
            });
        }
        Stage::Created { number, url } => {
            heading(ui, &format!("Created #{number}"), &url);
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::button(ui, Kind::Primary, "Done").clicked() {
                    keys.push(key(KeyCode::Enter));
                }
                if widgets::button(ui, Kind::Normal, "Open on GitHub").clicked() {
                    keys.push(ch('o'));
                }
                if matches!(f.kind, AK::Issue { .. })
                    && widgets::button(ui, Kind::Normal, "Start a task").clicked()
                {
                    keys.push(ch('l'));
                }
            });
        }
        Stage::Editing => {
            heading(ui, &format!("New {noun}"), "");
            label(ui, "TITLE");
            ui.add(egui::TextEdit::singleline(&mut f.title).desired_width(f32::INFINITY));
            let preview_id = egui::Id::unique("author-preview");
            let mut preview: bool = ui.data(|d| d.get_temp(preview_id)).unwrap_or(false);
            ui.horizontal(|ui| {
                label(ui, "DESCRIPTION");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.selectable_label(preview, "Preview").clicked() {
                        preview = true;
                    }
                    if ui.selectable_label(!preview, "Write").clicked() {
                        preview = false;
                    }
                });
            });
            ui.data_mut(|d| d.insert_temp(preview_id, preview));
            if preview {
                widgets::card(ui, |ui| {
                    ui.set_min_height(220.0);
                    if f.body.trim().is_empty() {
                        widgets::dim(ui, "Nothing to preview");
                    }
                    widgets::md(ui, &f.body);
                });
            } else {
                ui.add(
                    egui::TextEdit::multiline(&mut f.body)
                        .code_editor()
                        .hint_text("Markdown")
                        .desired_rows(12)
                        .desired_width(f32::INFINITY),
                );
            }
            match &mut f.kind {
                AK::Pr {
                    draft,
                    copy,
                    issue,
                    base,
                    head,
                    ..
                } => {
                    widgets::kv_mono(ui, "branch", &format!("{head} → {base}"));
                    ui.checkbox(draft, "Open as draft");
                    if issue.is_some() {
                        ui.checkbox(copy, "Copy the issue's milestone and labels");
                    }
                }
                AK::Issue {
                    milestone,
                    milestones,
                    labels,
                    all_labels,
                    status,
                    statuses,
                    ..
                } => {
                    label(ui, "MILESTONE");
                    combo(ui, "au-ms", milestone, milestones);
                    if !statuses.is_empty() {
                        label(ui, "STATUS");
                        combo(ui, "au-st", status, statuses);
                    }
                    if !all_labels.is_empty() {
                        label(ui, "LABELS");
                        ui.horizontal_wrapped(|ui| {
                            for l in all_labels.iter() {
                                let mut on = labels.contains(l);
                                if ui.checkbox(&mut on, l.as_str()).changed() {
                                    if on {
                                        labels.push(l.clone());
                                    } else {
                                        labels.retain(|x| x != l);
                                    }
                                }
                            }
                        });
                    }
                }
            }
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ok = !f.title.trim().is_empty();
                if ui
                    .add_enabled(
                        ok,
                        egui::Button::new(theme::strong("Review & create").color(theme::ON_ACCENT))
                            .fill(theme::ACCENT)
                            .min_size(egui::vec2(0.0, 28.0)),
                    )
                    .clicked()
                {
                    f.focus = 0;
                    keys.push(key(KeyCode::Enter));
                }
                if widgets::button(ui, Kind::Ghost, "Cancel").clicked() {
                    keys.push(key(KeyCode::Esc));
                }
            });
        }
    }
}

/// A dropdown over `options` with a "none" entry.
fn combo(ui: &mut Ui, id: &str, value: &mut Option<String>, options: &[String]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(value.clone().unwrap_or_else(|| "none".into()))
        .width(260.0)
        .show_ui(ui, |ui| {
            if ui.selectable_label(value.is_none(), "none").clicked() {
                *value = None;
            }
            for o in options {
                if ui
                    .selectable_label(value.as_deref() == Some(o), o)
                    .clicked()
                {
                    *value = Some(o.clone());
                }
            }
        });
}
