//! The scripted shell: tabs are package views over daemon models.
//!
//! The shell owns the tab bar, the query field, project focus, toasts, the confirmation
//! dialog and the effects (`copy`, `open_url`, `open_tab`, `refresh`, `launch`, and each
//! action's `on_result`); everything inside a tab is its view, drawn from a
//! [`widget::GuiWidget`] tree.
//!
//! The only GUI: `vett-gui` (and `vett gui`) starts it.

#[cfg(not(target_os = "android"))]
pub mod app;
pub mod cards;
pub mod component;
pub mod focus;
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
use vett_protocol::Surface;

/// Runs the scripted shell's window.
#[cfg(not(target_os = "android"))]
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
            let (remote, events) = vett_view::Remote::new(client.clone(), Surface::Gui);
            let sessions = client.sessions();
            // Not one that starts the daemon: the session does that, once.
            let asking = vett_client::Client::new(paths.socket());
            let factory = session::host_factory(remote.clone());
            let bridge = session::spawn(
                cc.egui_ctx.clone(),
                (paths.models_socket(), paths.data_dir.join("launchers")),
                factory,
                Some(client),
                Some((remote, events)),
            );
            let mut app = app::ScriptedApp::new(bridge);
            app.follow_agents(&cc.egui_ctx, sessions);
            app.follow_workflows(&cc.egui_ctx, asking);
            Ok(Box::new(app))
        }),
    )
}
