//! The vett Android client: egui views over [`vett_mobile`]'s models.
//!
//! On Android, `android_main` is the `NativeActivity` entry point. Elsewhere
//! `vett-mobile-preview` runs the same UI in a phone-sized window.

mod backend;
mod demo;
mod icons;
mod theme;
mod ui;
mod views;
mod widgets;

#[cfg(test)]
mod snapshots;

use std::path::PathBuf;

use eframe::egui;

pub use ui::MobileApp;

/// Where the app gets its data.
pub enum Source {
    /// Canned data, no daemon.
    Demo,
    /// The daemon on this machine's socket (desktop preview). Never starts one.
    Socket(PathBuf),
}

/// Runs the app until its window closes.
pub fn run(options: eframe::NativeOptions, source: Source) -> eframe::Result {
    eframe::run_native(
        "vett",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let backend = match source {
                Source::Demo => backend::Backend::Demo,
                Source::Socket(socket) => backend::Backend::Daemon(Box::new(
                    backend::Daemon::start(vett_client::Client::new(socket), cc.egui_ctx.clone())?,
                )),
            };
            Ok(Box::new(MobileApp::new(backend)))
        }),
    )
}

/// A window the size of a common phone, in points.
pub fn preview_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vett (mobile preview)")
            .with_inner_size([412.0, 892.0]),
        ..Default::default()
    }
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)] // the symbol android-activity's glue looks up by name
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    // Demo data until the paired-device transport exists (remote-access spec).
    if let Err(e) = run(options, Source::Demo) {
        eprintln!("vett: {e}");
    }
}
