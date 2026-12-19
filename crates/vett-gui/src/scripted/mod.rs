//! The scripted shell: tabs are Luau views (`gui.luau`) over daemon models.
//!
//! The shell owns the tab bar, the query field, project focus, toasts, the confirmation
//! dialog and the effects (`copy`, `open_url`, `open_tab`, `refresh`, `launch`, and each
//! action's `on_result`); everything inside a tab is its view, drawn from a
//! [`widget::GuiWidget`] tree.
//!
//! The only GUI: `vett-gui` (and `vett gui`) starts it.

pub mod app;
pub mod format;
pub mod keys;
pub mod launch;
pub mod render;
pub mod session;
pub mod shell;
pub mod widget;

#[cfg(test)]
mod tests;

use eframe::egui;
use vett_paths::Paths;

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
