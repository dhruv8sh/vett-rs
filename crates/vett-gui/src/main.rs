//! `vett-gui`: a desktop window onto the vett daemon.

mod app;
mod daemon;
mod state;
mod theme;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vett")
            .with_app_id("vett")
            .with_inner_size([1180.0, 760.0]),
        ..Default::default()
    };
    eframe::run_native(
        "vett",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            let daemon = daemon::Daemon::start(cc.egui_ctx.clone())?;
            Ok(Box::new(app::App::new(daemon)))
        }),
    )
}
