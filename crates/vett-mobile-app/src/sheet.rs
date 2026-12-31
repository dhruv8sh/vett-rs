//! A sheet from the bottom of the screen, where a thumb reaches, and the rows in it.

use eframe::egui::{self, Align2, RichText, Sense, Ui, Vec2};
use vett_gui::components as c;
use vett_gui::icons::{self, Icon};
use vett_gui::theme;

/// The least height a finger hits, in points.
pub const TOUCH: f32 = 48.0;

/// Shows `content` in a sheet; `true` when a tap beside it closes it.
pub fn sheet(ctx: &egui::Context, id: &str, content: impl FnOnce(&mut Ui)) -> bool {
    let id = egui::Id::unique(id);
    let room = ctx.content_rect().size();
    let area = egui::Modal::default_area(id).anchor(Align2::CENTER_BOTTOM, Vec2::ZERO);
    let frame = c::surface(None)
        .corner_radius(egui::CornerRadius {
            nw: 20,
            ne: 20,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin::same(16));
    let shown = egui::Modal::new(id)
        .area(area)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_width(room.x - 34.0);
            // An area gets 400 points unless asked otherwise.
            ui.set_max_height(room.y * 0.8);
            let mut scroll = egui::ScrollArea::vertical();
            if opened(ui, id) {
                scroll = scroll.vertical_scroll_offset(0.0);
            }
            scroll
                .max_height(room.y * 0.8)
                .auto_shrink([false, true])
                .show(ui, content);
        });
    shown.backdrop_response.clicked()
}

/// Whether the sheet `id` was not there the frame before.
fn opened(ui: &Ui, id: egui::Id) -> bool {
    let frame = ui.ctx().cumulative_frame_nr();
    let before = ui.data_mut(|d| {
        let last = d.get_temp_mut_or_insert_with(id.with("last shown"), || 0);
        std::mem::replace(last, frame)
    });
    frame > before + 1
}

/// A line of a sheet to tap.
pub fn row(ui: &mut Ui, icon: Option<Icon>, text: &str, on: bool) -> bool {
    let size = Vec2::new(ui.available_width(), TOUCH);
    let (at, resp) = ui.allocate_exact_size(size, Sense::click());
    if on || resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(at, 10.0, theme::bg3());
    }
    let mut x = at.left() + 12.0;
    if let Some(icon) = icon {
        let r = egui::Rect::from_center_size(egui::pos2(x + 9.0, at.center().y), Vec2::splat(18.0));
        icons::paint(ui.painter(), r, icon, theme::text2());
        x += 32.0;
    }
    ui.painter().with_clip_rect(at).text(
        egui::pos2(x, at.center().y),
        Align2::LEFT_CENTER,
        text,
        theme::ui_font(15.0),
        theme::text(),
    );
    resp.clicked()
}

pub fn title(ui: &mut Ui, text: &str) {
    let font = egui::FontId::new(17.0, theme::bold());
    ui.label(RichText::new(text).font(font).color(theme::text()));
    ui.add_space(8.0);
}
