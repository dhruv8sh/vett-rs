//! The vett Android app: the packages' phone pages, drawn by `vett-gui`'s renderer inside a
//! phone's chrome, over a paired computer's daemon.
//!
//! Nothing here knows a package: tabs and pages come from the catalogue the daemon gives a
//! `Surface::Mobile` client, again on every connect. On Android `android_main` starts it;
//! elsewhere `vett-mobile-preview` runs the same app in a phone-sized window.

#[cfg(target_os = "android")]
mod android;
mod app;
mod chrome;
mod kept;
mod link;
mod paired;
mod pairing;
mod sheet;
pub mod system;

use std::path::PathBuf;

use eframe::egui;
use vett_paths::Paths;

pub use app::MobileApp;
use system::{Desktop, System};

/// Where the app gets its pages.
pub enum Source {
    /// This machine's own daemon (preview). Never starts one.
    Socket(Paths),
    /// A paired computer's daemon, with what is kept of it in this directory; the pairing
    /// screen first if there is none.
    Paired(PathBuf),
}

/// Runs the app until its window closes.
pub fn run(options: eframe::NativeOptions, source: Source) -> eframe::Result {
    run_with(options, source, Box::new(Desktop))
}

fn run_with(
    options: eframe::NativeOptions,
    source: Source,
    system: Box<dyn System>,
) -> eframe::Result {
    eframe::run_native(
        "vett",
        options,
        Box::new(move |cc| {
            #[cfg(target_os = "android")]
            android::wake(&cc.egui_ctx);
            Ok(Box::new(MobileApp::new(source, system, &cc.egui_ctx)))
        }),
    )
}

/// A window the size of a common phone, in points.
pub fn preview_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vett (phone preview)")
            .with_inner_size([412.0, 892.0]),
        ..Default::default()
    }
}
