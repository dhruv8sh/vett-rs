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

fn parse_launch_args() -> engine::LaunchArgs {
    let mut args = engine::LaunchArgs::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--open" => args.open = it.next(),
            "--script" => args.script = it.next().map(PathBuf::from),
            "--trace-out" => args.trace_out = it.next().map(PathBuf::from),
            other if other.starts_with("vett://") && args.open.is_none() => {
                args.open = Some(other.to_string());
            }
            _ => {}
        }
    }
    args
}

fn main() -> std::process::ExitCode {
    let mut launch = parse_launch_args();
    let script_slot = launch
        .script
        .as_ref()
        .map(|_| std::sync::Arc::new(std::sync::Mutex::new(None)));
    launch.script_result.clone_from(&script_slot);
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
    if let Err(e) = eframe::run_native(
        "vett",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let engine = engine::Engine::start_with(cc.egui_ctx.clone(), launch)?;
            Ok(Box::new(app::App::new(engine, cc.egui_ctx.clone())))
        }),
    ) {
        eprintln!("vett-gui failed: {e}");
        return std::process::ExitCode::FAILURE;
    }
    if let Some(slot) = script_slot
        && let Some(report) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    {
        if let Ok(json) = serde_json::to_string_pretty(&report) {
            println!("{json}");
        }
        if !report.passed {
            return std::process::ExitCode::FAILURE;
        }
    }
    std::process::ExitCode::SUCCESS
}
