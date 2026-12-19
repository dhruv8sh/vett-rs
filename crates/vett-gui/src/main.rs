//! `vett-gui`: the vett TUI's features in a desktop window.

mod app;
mod canvas;
mod cells;
mod demo;
mod dialogs;
mod engine;
mod input;
mod palette;
mod query;
mod scripted;
mod term;
mod theme;
mod views;
mod widgets;

use std::path::PathBuf;
use std::time::Duration;

use eframe::egui;
use vett_client::{Autostart, Client};
use vett_paths::Paths;

/// A client that starts the daemon when the `vett` binary sits beside this one.
pub fn client(paths: &Paths) -> Client {
    let client = Client::new(paths.socket());
    match vett_binary() {
        Some(program) => client.with_autostart(Autostart {
            program,
            log_file: paths.daemon_log(),
            startup_error: paths.startup_error_file(),
            wait: Duration::from_secs(5),
        }),
        None => client,
    }
}

fn vett_binary() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name("vett");
    p.is_file().then_some(p)
}

fn main() -> eframe::Result {
    let env = std::env::var("VETT_GUI_SCRIPTED").ok();
    if scripted::selected(std::env::args().skip(1), env.as_deref()) {
        let paths = match Paths::resolve() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("vett-gui: {e}");
                std::process::exit(2);
            }
        };
        let client = client(&paths);
        return scripted::run(paths, client);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vett")
            .with_app_id("vett")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 420.0]),
        // 4x MSAA for the GPU's own edges; egui feathers its shapes as well (theme::apply).
        multisampling: 4,
        ..Default::default()
    };
    eframe::run_native(
        "vett",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            let engine = engine::Engine::start(cc.egui_ctx.clone())?;
            Ok(Box::new(app::App::new(engine, cc.egui_ctx.clone())))
        }),
    )
}
