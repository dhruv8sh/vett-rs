//! The dialog of projects and focus groups.

use eframe::egui::{self, RichText, Ui};
use vett_view::{FocusAsk, FocusDialog, FocusItem};

use super::shell::Command;
use crate::theme;

/// The groups above the projects, or what the dialog asks. `typed` is the name being typed:
/// kept here, since the session's answer comes a frame or more after a key.
pub(super) fn focus_dialog(
    ui: &mut Ui,
    dialog: &FocusDialog,
    typed: &mut Option<String>,
    out: &mut Vec<Command>,
) {
    let key = |k: &str| Command::Key(k.to_owned());
    if let Some(name) = dialog.name() {
        let what = match dialog.ask() {
            Some(FocusAsk::Rename { from, .. }) => format!("New name of {from}"),
            _ => "Save the ticked projects as a group called".to_owned(),
        };
        ui.label(RichText::new(what).color(theme::text2()));
        let opened = typed.is_none();
        let text = typed.get_or_insert_with(|| name.to_owned());
        let field = ui.add(
            egui::TextEdit::singleline(text)
                .char_limit(40)
                .desired_width(f32::INFINITY),
        );
        if opened {
            field.request_focus();
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Save").clicked() || entered {
                out.extend([Command::GroupName(text.clone()), key("enter")]);
                // It is asked again when it cannot be.
                field.request_focus();
            }
            // `esc` takes the focus from the field first, so the window passes it on.
            if ui.button("Cancel").clicked() {
                out.push(key("esc"));
            }
        });
    } else if let Some(ask) = dialog.ask() {
        *typed = None;
        let (what, yes) = match ask {
            FocusAsk::Delete { name } => (
                format!("Delete the group {name}? Its projects stay."),
                "Delete",
            ),
            FocusAsk::Replace { name }
            | FocusAsk::Save { name }
            | FocusAsk::Rename { name, .. } => (
                format!("There is a group {name}. Replace its projects with the ticked ones?"),
                "Replace",
            ),
        };
        ui.label(what);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(yes).clicked() {
                out.push(key("y"));
            }
            if ui.button("Cancel").clicked() {
                out.push(key("n"));
            }
        });
    } else {
        *typed = None;
        focus_items(ui, dialog, out);
    }
    if let Some(note) = dialog.note() {
        ui.add_space(6.0);
        ui.label(RichText::new(note).color(theme::yellow()));
    }
}

fn focus_items(ui: &mut Ui, dialog: &FocusDialog, out: &mut Vec<Command>) {
    let key = |k: &str| Command::Key(k.to_owned());
    let has_groups = matches!(dialog.items().next(), Some(FocusItem::Group { .. }));
    egui::ScrollArea::vertical()
        .max_height(420.0)
        .show(ui, |ui| {
            let mut titled = [!has_groups, !has_groups];
            for (i, item) in dialog.items().enumerate() {
                let (part, title) = match item {
                    FocusItem::Group { .. } => (0, "Groups"),
                    FocusItem::Project { .. } => (1, "Projects"),
                };
                if !std::mem::replace(&mut titled[part], true) {
                    ui.add_space(4.0);
                    ui.label(RichText::new(title).size(12.0).color(theme::text3()));
                }
                let line = match item {
                    FocusItem::Group { group, shown } => {
                        let mark = if shown { "› " } else { "" };
                        format!("{mark}{}: {}", group.name, group.projects.join(", "))
                    }
                    FocusItem::Project { name, ticked } => {
                        format!("{} {name}", if ticked { "[x]" } else { "[ ]" })
                    }
                };
                if ui.selectable_label(i == dialog.cursor(), line).clicked() {
                    out.push(Command::PickFocus(i));
                }
            }
        });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let on_group = dialog.on_group().is_some();
        let label = if on_group { "Focus" } else { "Apply" };
        for (label, k, shown) in [
            (label, "enter", true),
            ("All projects", "a", true),
            ("Save as group…", "s", true),
            ("Rename…", "r", on_group),
            ("Delete…", "d", on_group),
            ("Cancel", "esc", true),
        ] {
            if shown && ui.button(label).clicked() {
                out.push(key(k));
            }
        }
    });
}
