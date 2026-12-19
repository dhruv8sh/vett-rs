//! The scripted shell: tabs are Luau views (`gui.luau`) over daemon models.
//!
//! Nothing here uses vett-tui. The shell owns the tab bar, the query field, project focus,
//! toasts, the confirmation dialog and the effects `copy`, `open_url` and `open_tab`;
//! everything inside a tab is its view, drawn from a [`widget::GuiWidget`] tree.
//!
//! Started by `vett-gui --scripted` or `VETT_GUI_SCRIPTED=1`.

pub mod app;
pub mod effects;
pub mod format;
pub mod keys;
pub mod render;
pub mod session;
pub mod shell;
pub mod widget;

#[cfg(test)]
mod tests;

use eframe::egui;
use vett_paths::Paths;

/// Whether this run should start the scripted shell.
pub fn selected(args: impl IntoIterator<Item = String>, env: Option<&str>) -> bool {
    args.into_iter().any(|a| a == "--scripted")
        || env.is_some_and(|v| !v.is_empty() && v != "0" && v != "false")
}

/// Runs the scripted shell's window.
pub fn run(paths: Paths, client: vett_client::Client) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vett")
            .with_app_id("vett")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 420.0]),
        multisampling: 4,
        ..Default::default()
    };
    eframe::run_native(
        "vett",
        options,
        Box::new(move |cc| {
            crate::theme::apply(&cc.egui_ctx);
            let factory = session::host_factory(paths.clone(), client.clone());
            let bridge = session::spawn(
                cc.egui_ctx.clone(),
                paths.models_socket(),
                factory,
                Some(client),
            );
            Ok(Box::new(app::ScriptedApp::new(bridge)))
        }),
    )
}
