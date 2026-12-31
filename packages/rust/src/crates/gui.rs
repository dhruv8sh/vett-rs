//! The highlighted crate on the desktop and a phone.

use serde_json::Value;
use vett_sdk::egui::{Button, FontId, Frame, Margin, RichText, ScrollArea, Stroke, Ui};
use vett_sdk::gui::style::{self, DARK};
use vett_ui::{copy, s, tilde, truthy};

use super::view::launch;

/// Draws `r`; answers with what a pressed button does. On a phone the page has the buttons.
pub(super) fn draw(ui: &mut Ui, r: &Value, phone: bool) -> Value {
    let mut effects = Value::Null;
    let big = |t: String| RichText::new(t).font(FontId::new(20.0, style::bold()));
    let quiet = |t: String| RichText::new(t).color(DARK.text2);
    ui.horizontal_wrapped(|ui| {
        ui.label(big(super::view::name(r)));
        let version = s(&r["version"]);
        if !version.is_empty() {
            Frame::new()
                .stroke(Stroke::new(1.0, DARK.line_hi))
                .corner_radius(style::R_WIDGET)
                .inner_margin(Margin::symmetric(8, 2))
                .show(ui, |ui| ui.label(RichText::new(version).color(DARK.accent)));
        }
    });
    ui.label(quiet(format!(
        "{} · {}",
        s(&r["project"]),
        s(&r["location"])
    )));
    if !phone {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (label, does) in [
                ("Editor", launch("editor", r)),
                ("Terminal", launch("terminal", r)),
                ("Copy path", copy(&s(&r["path"]))),
            ] {
                if ui.add(Button::new(label)).clicked() {
                    effects = does;
                }
            }
        });
    }
    ui.add_space(8.0);
    ScrollArea::vertical().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let description = s(&r["description"]);
        if truthy(&r["broken"]) {
            ui.label(RichText::new(description).color(DARK.red));
        } else if description.is_empty() {
            ui.label(RichText::new("no description").color(DARK.text3));
        } else {
            ui.label(description);
        }
        ui.add_space(8.0);
        let path = s(&r["path"]);
        let path = if phone { tilde(&path) } else { path };
        ui.label(quiet(path).monospace());
    });
    effects
}
